//! [`SnapshotTable`]: one table of a snapshot, over which the reads run.

use std::{
    collections::{HashMap, HashSet},
    sync::Arc,
};

use redb::{ReadOnlyTable, ReadableTable};
use smol_str::SmolStr;

use super::{SnapshotState, TableReads};

use crate::{
    cache::PathCache,
    codec::{ArchivedDir, Depth},
    engine::{
        data_def,
        directories_of,
        entry_split,
        fetch_entry_kind,
        get_entry_kind,
        held_by_entry,
        name_in_entry,
        open_existing,
        read_head,
        with_entry,
        Directories,
        EngineResult,
        EntryBlob,
        EntryBytes,
        Format,
        Head,
        INDEX_TABLE,
        META_TABLE,
    },
    entry::EntryKind,
    error::AdbResult,
    index::{
        registry::{self, IndexEntry},
        scan::{self, RowVisitor},
        Names,
        Pattern,
        Span,
    },
    path::APath,
    txn::grab::Grab,
    AKey,
};

#[cfg(feature = "permissions")]
use crate::{
    acl::Rights,
    error::AdbError,
    inode::{decode_meta, read_inode_bytes, Acl, Meta},
    perm::{self, Principal},
};

#[cfg(feature = "entry-timestamps")]
use crate::{
    inode::{read_timestamps, NodeTimestamps, INODES_TABLE},
    time::timestamp_now,
    txn::lock::lock,
};

/// One table of a snapshot, over which the reads run: the primitives of [`Grab`] over a committed version.
///
/// It borrows the two parts of what the snapshot holds for them, for the time of one read.
/// It is a type rather than a trait that a [`ReadTxn`](crate::txn::ReadTxn) would implement:
/// each program that uses the library would then compile again all that is written over that trait.
pub(crate) struct SnapshotTable<'s> {
    /// What the tables of the snapshot share.
    pub(super) snapshot: &'s SnapshotState,
    /// What the snapshot keeps of this one.
    pub(super) reads:    &'s TableReads,
}

impl<'s> SnapshotTable<'s> {
    /// The table of which `snapshot` keeps `reads`.
    #[inline]
    pub(in crate::txn) fn new(snapshot: &'s SnapshotState, reads: &'s TableReads) -> Self {
        Self {
            snapshot,
            reads,
        }
    }

    /// The generation of the version that the snapshot reads, which tags each cache lookup.
    pub(in crate::txn) fn generation(&self) -> u64 {
        self.snapshot.generation
    }

    /// The path and blob caches of the table.
    pub(in crate::txn) fn cache(&self) -> &'s PathCache {
        self.reads.table.cache()
    }

    /// Buffers a content read of each of `akeys`, all at one time, in this snapshot's access log,
    /// persisted later by a committed write or an explicit flush.
    ///
    /// A read-only handle records none: one on a database opened read-only, none of whose handles may commit or flush,
    /// so that its access times would stay buffered for the life of the database;
    /// and the guest of a protected database, which may neither commit nor flush,
    /// so that its access times would stay buffered as well, unless another handle of the database,
    /// one that may write, persisted them.
    #[cfg(feature = "entry-timestamps")]
    fn buffer_access(&self, akeys: &[AKey]) {
        if akeys.is_empty() {
            return;
        }

        if self.snapshot.inner.is_read_only() {
            return;
        }

        #[cfg(feature = "permissions")]
        if self.snapshot.principal.is_guest() {
            return;
        }

        let when = timestamp_now();

        lock(&self.reads.access_log).extend(akeys.iter().map(|&akey| (akey, when)));
    }

    /// The data table handle, opened lazily on the first cache-missing access and
    /// memoised for the snapshot (see the [`data_table`](TableReads::data_table) field).
    /// `None` if the table has never been written. A warm read that never calls this
    /// opens no table at all.
    fn data(&self) -> AdbResult<Option<&ReadOnlyTable<u128, EntryBytes>>> {
        let reads = self.reads;
        if let Some(slot) = reads.data_table.get() {
            return Ok(slot.as_ref());
        }

        let opened = open_existing(&self.snapshot.txn, data_def(reads.table.id()))?;

        // On a race another thread may have set it first; keep whichever won.
        let _ = reads.data_table.set(opened);

        Ok(reads
            .data_table
            .get()
            .expect("the data table slot was just set")
            .as_ref())
    }

    /// The entry blob for `akey` in `table`, served from the blob cache or else read
    /// from the engine (see [`read_blob`](Self::read_blob)). `None` if the a-node is
    /// absent.
    fn blob_at<'t>(
        &'t self,
        table: &'t ReadOnlyTable<u128, EntryBytes>,
        akey: AKey,
    ) -> AdbResult<Option<EntryBlob<'t>>> {
        if let Some(blob) = self.cache().get_blob(self.generation(), akey)? {
            return Ok(Some(EntryBlob::shared(blob)));
        }

        self.read_blob(table, akey)
    }

    /// The entry blob for `akey`, read from the engine after a blob-cache miss. An
    /// entry within the blob cache's size limit is copied once into it and shared from
    /// there; any other — a larger one, or any entry once the caches have moved past
    /// this snapshot — is borrowed in place from the engine's page, never copied.
    /// `None` if the a-node is absent.
    fn read_blob<'t>(
        &'t self,
        table: &'t ReadOnlyTable<u128, EntryBytes>,
        akey: AKey,
    ) -> AdbResult<Option<EntryBlob<'t>>> {
        let Some(page) = table.get(u128::from(akey)).engine()? else {
            return Ok(None);
        };

        if !self.cache().admits_blob(self.generation(), page.value().len()) {
            return Ok(Some(EntryBlob::page(page)));
        }

        let blob = Arc::<[u8]>::from(page.value());
        self.cache().put_blob(self.generation(), akey, Arc::clone(&blob))?;

        Ok(Some(EntryBlob::shared(blob)))
    }

    /// Hands `read` the entry of `akey` where it stands: the copy that the blob cache holds, or else the engine's page,
    /// of which it leaves no copy there. `None` if the a-node is absent.
    fn read_in_place<R>(&self, akey: AKey, read: impl FnOnce(&[u8]) -> AdbResult<R>) -> AdbResult<Option<R>> {
        if let Some(blob) = self.cache().get_blob(self.generation(), akey)? {
            return read(&blob).map(Some);
        }

        match self.data()? {
            Some(table) => with_entry(table, akey, read),
            None => Ok(None),
        }
    }

    /// Whether ACL enforcement applies — a protected database read as a real
    /// principal (guest or an authenticated user), not an unrestricted handle.
    #[cfg(feature = "permissions")]
    fn enforced(&self) -> bool {
        !matches!(self.snapshot.principal.as_ref(), Principal::Unrestricted)
    }

    /// A-node `akey`'s decoded metadata (ACL + both integrity tags), served from the
    /// shared inode-bytes cache or read once from `$inodes` and then cached. The
    /// cached bytes are principal-independent; the ACL check and integrity verify that
    /// consume this still run per read on the reading principal. All-`None` if the
    /// a-node has no inode yet.
    #[cfg(feature = "permissions")]
    fn meta(&self, akey: AKey) -> AdbResult<Meta> {
        // Warm path: decode the cached bytes without touching the engine.
        if let Some(bytes) = self.cache().get_inode(self.generation(), akey)? {
            return decode_meta(&bytes);
        }

        let Some(inodes) = self.snapshot.inodes()? else {
            return Ok((None, None, None));
        };

        match read_inode_bytes(inodes, self.reads.table.id(), akey)? {
            Some(bytes) => {
                let bytes = Arc::new(bytes);
                self.cache().put_inode(self.generation(), akey, Arc::clone(&bytes))?;

                decode_meta(&bytes)
            }
            None => Ok((None, None, None)),
        }
    }

    /// Checks the `needed` grade on `akey` against its ACL. A no-op when enforcement
    /// is off.
    #[cfg(feature = "permissions")]
    fn authorize_target(&self, akey: AKey, needed: Rights) -> AdbResult<()> {
        if !self.enforced() {
            // no-coverage:start — `authorize` only gets here on a protected database
            return Ok(());
            // no-coverage:stop
        }

        let (acl, ..) = self.meta(akey)?;

        perm::access::authorize(&self.snapshot.principal, akey, acl.as_ref(), needed)
    }

    /// Checks a-node `akey`'s integrity tag over `blob`, given metadata the caller has
    /// **already decoded** (its ACL and both tags, read once). An authenticated
    /// reader checks the fast keyed MAC; a keyless guest checks the Ed25519 signature
    /// with the public key; an unrestricted handle has nothing to verify.
    #[cfg(feature = "permissions")]
    fn check_tag(
        &self,
        akey: AKey,
        blob: &[u8],
        acl: Option<&Acl>,
        mac: Option<[u8; 32]>,
        sig: Option<[u8; crate::crypto::SIG_LEN]>,
    ) -> AdbResult<()> {
        let table = self.reads.table.id();

        match self.snapshot.principal.as_ref() {
            // An authenticated reader verifies the fast keyed MAC.
            Principal::User(session) => {
                // A blob MAC-verified earlier this generation needs no re-check:
                // within a generation the snapshot is immutable (redb MVCC), so the
                // same bytes would give the same result, and the MAC is keyed by the
                // database-global integrity key (so the outcome is principal-independent
                // and safe to share). The cache is empty after a reopen, so at-rest
                // tampering is still caught on the first read.
                if self.cache().get_mac_verified(self.generation(), akey)? {
                    return Ok(());
                }

                let acl = acl.map_or_default(|acl| acl.encode());
                let expected = perm::integrity::mac_value(session.key(), table, akey, blob, &acl);

                match mac {
                    Some(mac) if perm::integrity::ct_eq(&mac, &expected) => {
                        self.cache().put_mac_verified(self.generation(), akey)?;

                        Ok(())
                    }
                    _ => Err(self.tampered()),
                }
            }

            // A keyless guest verifies the Ed25519 signature with the public key: it
            // can check integrity without being able to forge (seal) a value.
            Principal::Guest {
                pubkey,
                ..
            } => {
                let acl = acl.map_or_default(|acl| acl.encode());

                match sig {
                    Some(sig) if perm::integrity::verify_value(pubkey, table, akey, blob, &acl, &sig) => Ok(()),
                    _ => Err(self.tampered()),
                }
            }

            // no-coverage:start — an unrestricted handle, which has nothing to verify, never gets here
            Principal::Unrestricted => Ok(()),
            // no-coverage:stop
        }
    }

    /// The tamper error naming the table.
    #[cfg(feature = "permissions")]
    fn tampered(&self) -> AdbError {
        AdbError::Tampered(format!(
            "integrity check failed for an a-node in table '{}'",
            self.reads.table.name()
        ))
    }

    /// Verifies a-node `akey`'s integrity tag over `blob` — the keyed MAC for an
    /// authenticated user, the signature for a guest. A no-op for an unrestricted
    /// handle (a non-protected database has no tags). The ACL and tag come from one
    /// (cache-served) inode decode.
    #[cfg(feature = "permissions")]
    fn verify_integrity(&self, akey: AKey, blob: &[u8]) -> AdbResult<()> {
        if !self.enforced() {
            // no-coverage:start — `verify` skips an unrestricted handle before it gets here
            return Ok(());
            // no-coverage:stop
        }

        let (acl, mac, sig) = self.meta(akey)?;

        self.check_tag(akey, blob, acl.as_ref(), mac, sig)
    }

    /// Resolves `path` with a `walk` check on every directory traversed, bypassing
    /// the shared path cache (which is not principal-scoped). `None` if a component
    /// along the way is missing.
    ///
    /// Both checks of a directory are remembered for the life of the snapshot: the resolution of many paths,
    /// as those that an index query finds, checks each directory once, however many of them go through it.
    #[cfg(feature = "permissions")]
    fn resolve_enforced(&self, table: &ReadOnlyTable<u128, EntryBytes>, path: &APath) -> AdbResult<Option<AKey>> {
        let reads = self.reads;

        let mut akey = AKey::ROOT;
        for name in path.names() {
            // One (cache-served) inode fetch per directory: the ACL authorizes the
            // traversal and, with a tag, verifies the directory blob just below.
            let meta = if reads.access_memoed(akey) && reads.verify_memoed(akey) {
                None
            } else {
                let meta = self.meta(akey)?;
                perm::access::authorize(&self.snapshot.principal, akey, meta.0.as_ref(), Rights::Access)?;

                Some(meta)
            };

            let Some(blob) = self.blob_at(table, akey)? else {
                return Ok(None);
            };

            // A tampered directory blob could redirect a name to another a-node, so
            // verify each directory descended through (for a keyed principal).
            if let Some((acl, mac, sig)) = meta {
                self.check_tag(akey, &blob, acl.as_ref(), mac, sig)?;
                reads.memo_access(akey);
                reads.memo_verified(akey);
            }

            let (kind, payload) = entry_split(&blob)?;
            if kind != EntryKind::Dir {
                return Ok(None);
            }

            match ArchivedDir::new(payload)?.get(name.as_str())? {
                Some(child) => akey = child,
                None => return Ok(None),
            }
        }

        Ok(Some(akey))
    }

    /// Walks the directory tree from the root to resolve `path`, caching the result.
    /// The caller has already consulted the path cache (a miss) and opened `table`;
    /// this is the un-enforced walk (a protected database uses `resolve_enforced` instead).
    fn resolve_walk(&self, table: &ReadOnlyTable<u128, EntryBytes>, path: &APath) -> AdbResult<Option<AKey>> {
        let mut akey = AKey::ROOT;
        for name in path.names() {
            let Some(blob) = self.blob_at(table, akey)? else {
                return Ok(None);
            };

            let (kind, payload) = entry_split(&blob)?;
            if kind != EntryKind::Dir {
                return Ok(None);
            }

            match ArchivedDir::new(payload)?.get(name.as_str())? {
                Some(child) => akey = child,
                None => return Ok(None),
            }
        }

        self.cache().put_path(self.generation(), path.clone(), akey)?;

        Ok(Some(akey))
    }
}

/// Each entry is read in place: a search that goes through many directories takes no other entry out of the caches.
impl Directories for SnapshotTable<'_> {
    fn head(&self, akey: AKey) -> AdbResult<Option<Head>> {
        self.read_in_place(akey, read_head)
    }

    fn directories(&self) -> AdbResult<HashSet<AKey>> {
        Ok(self.data()?.map(directories_of).transpose()?.unwrap_or_default())
    }

    fn name_in(&self, dir: AKey, akey: AKey) -> AdbResult<Option<SmolStr>> {
        Ok(self.read_in_place(dir, |entry| name_in_entry(entry, akey))?.flatten())
    }

    fn held_by(&self, dir: AKey, among: &HashSet<AKey>) -> AdbResult<Vec<AKey>> {
        Ok(self
            .read_in_place(dir, |entry| held_by_entry(entry, among))?
            .unwrap_or_default())
    }
}

impl Grab for SnapshotTable<'_> {
    fn table_id(&self) -> &str {
        self.reads.table_id()
    }

    fn name_of_table(&self, id: &str) -> AdbResult<Option<String>> {
        // The snapshot keeps this table open: to open it again would take as long as all the rest.
        if id == self.table_id() && self.data()?.is_some() {
            return self.snapshot.name_of_held(id).map(Some);
        }

        self.snapshot.name_of_table(id)
    }

    fn resolve(&self, path: &APath) -> AdbResult<Option<AKey>> {
        // A protected database resolves with per-directory access checks and cannot
        // use the (principal-agnostic) shared path cache, so it needs the table first.
        #[cfg(feature = "permissions")]
        if self.enforced() {
            let enforced_paths = &self.reads.enforced_paths;

            // A resolution memoed earlier this snapshot skips the re-walk and its
            // per-segment inode reads, ACL checks and MAC verifies.
            if let Ok(memo) = enforced_paths.lock()
                && let Some(&akey) = memo.get(path)
            {
                return Ok(Some(akey));
            }

            let Some(table) = self.data()? else {
                return Ok(path.is_root().then_some(AKey::ROOT));
            };

            let resolved = self.resolve_enforced(table, path)?;
            if let Some(akey) = resolved
                && let Ok(mut memo) = enforced_paths.lock()
            {
                memo.insert(path.clone(), akey);
            }

            return Ok(resolved);
        }

        // Warm path: a cached resolution is returned without opening the data table.
        if let Some(akey) = self.cache().get_path(self.generation(), path)? {
            return Ok(Some(akey));
        }

        // Miss: the root always resolves even before the table is materialized; any
        // named component needs the table.
        let Some(table) = self.data()? else {
            return Ok(path.is_root().then_some(AKey::ROOT));
        };

        self.resolve_walk(table, path)
    }

    fn entry_blob(&self, akey: AKey) -> AdbResult<Option<EntryBlob<'_>>> {
        // Warm path: a cached blob is served without opening the data table.
        if let Some(blob) = self.cache().get_blob(self.generation(), akey)? {
            return Ok(Some(EntryBlob::shared(blob)));
        }

        match self.data()? {
            Some(table) => self.read_blob(table, akey),
            None => Ok(None),
        }
    }

    fn entry_kind(&self, akey: AKey) -> AdbResult<Option<EntryKind>> {
        // Warm path: a kind the caches hold, on its own or as the tag of a cached copy, opens no table.
        if let Some(kind) = self.cache().get_kind(self.generation(), akey)? {
            return Ok(Some(kind));
        }

        if let Some(blob) = self.cache().get_blob(self.generation(), akey)? {
            return Ok(Some(get_entry_kind(&blob)?));
        }

        // A miss reads the tag in place, out of the engine's page, and caches the kind alone, never the entry.
        let Some(table) = self.data()? else {
            return Ok(None);
        };

        let kind = fetch_entry_kind(table, akey)?;
        if let Some(kind) = kind {
            self.cache().put_kind(self.generation(), akey, kind)?;
        }

        Ok(kind)
    }

    fn format(&self) -> &'static dyn Format {
        self.snapshot.inner.format()
    }

    fn root_depth(&self) -> Depth {
        self.snapshot.inner.root_depth()
    }

    fn lookup_index(&self, index: &str) -> AdbResult<Option<IndexEntry>> {
        let meta = self.snapshot.txn.open_table(META_TABLE).engine()?;

        registry::lookup(&meta, self.reads.table.id(), index)
    }

    fn scan_index(&self, rows: &Span, backward: bool, visit: &mut RowVisitor<'_>) -> AdbResult<()> {
        let Some(index_table) = open_existing(&self.snapshot.txn, INDEX_TABLE)? else {
            return Ok(());
        };

        scan::each_row_of(&index_table, rows, backward, visit)
    }

    fn names_of(&self, pattern: &Pattern, scope: &APath, wanted: HashSet<AKey>) -> AdbResult<HashMap<AKey, Names>> {
        match self.data()? {
            Some(data) => pattern.names_of(data, scope, wanted),
            None => Ok(HashMap::new()),
        }
    }

    #[cfg(feature = "permissions")]
    fn principal(&self) -> &Principal {
        &self.snapshot.principal
    }

    #[cfg(feature = "permissions")]
    fn authorize(&self, akey: AKey, needed: Rights) -> AdbResult<()> {
        if !self.enforced() {
            return Ok(());
        }

        // Reads only ever need `Access`, so memoing that one grade covers them; any
        // stronger grade always re-checks (it never reaches here on a read).
        if needed != Rights::Access {
            // no-coverage:start — a read only ever needs `Access`
            return self.authorize_target(akey, needed);
            // no-coverage:stop
        }

        if self.reads.access_memoed(akey) {
            return Ok(());
        }

        self.authorize_target(akey, needed)?;
        self.reads.memo_access(akey);

        Ok(())
    }

    #[cfg(feature = "permissions")]
    fn verifies(&self, _akey: AKey) -> bool {
        // A snapshot holds nothing of its own: a reader with a key checks every a-node.
        self.enforced()
    }

    #[cfg(feature = "permissions")]
    fn verify(&self, akey: AKey, blob: &[u8]) -> AdbResult<()> {
        // An unrestricted handle has nothing to verify (and no memo to keep).
        if !self.verifies(akey) {
            return Ok(());
        }

        if self.reads.verify_memoed(akey) {
            return Ok(());
        }

        self.verify_integrity(akey, blob)?;
        self.reads.memo_verified(akey);

        Ok(())
    }

    #[cfg(feature = "permissions")]
    fn acl_of(&self, akey: AKey) -> AdbResult<Option<Acl>> {
        let (acl, ..) = self.meta(akey)?;

        Ok(acl)
    }

    #[cfg(feature = "permissions")]
    fn gid_of(&self, group: &str) -> AdbResult<Option<u32>> {
        let meta = self.snapshot.txn.open_table(META_TABLE).engine()?;

        perm::store::gid_of(&meta, group)
    }

    #[cfg(feature = "permissions")]
    fn user_name(&self, uid: u32) -> AdbResult<Option<String>> {
        let meta = self.snapshot.txn.open_table(META_TABLE).engine()?;

        perm::store::name_of_user(&meta, uid)
    }

    #[cfg(feature = "permissions")]
    fn group_name(&self, gid: u32) -> AdbResult<Option<String>> {
        let meta = self.snapshot.txn.open_table(META_TABLE).engine()?;

        perm::store::name_of_group(&meta, gid)
    }

    #[cfg(feature = "entry-timestamps")]
    fn record_accesses(&self, akeys: &[AKey]) {
        self.buffer_access(akeys);
    }

    #[cfg(feature = "entry-timestamps")]
    fn timestamps_of(&self, akey: AKey) -> AdbResult<Option<NodeTimestamps>> {
        let Some(inodes) = open_existing(&self.snapshot.txn, INODES_TABLE)? else {
            return Ok(None);
        };

        read_timestamps(&inodes, self.reads.table.id(), akey)
    }
}
