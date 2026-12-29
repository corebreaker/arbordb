//! The opaque read transaction: a consistent snapshot of one table.

use std::{
    collections::{HashMap, HashSet},
    sync::{Arc, OnceLock},
};

#[cfg(feature = "entry-timestamps")]
use std::sync::Mutex;

use redb::{ReadOnlyTable, ReadTransaction, ReadableTable};
use smol_str::SmolStr;

use super::{
    query::{IndexQuery, QueryTxn},
    grab::{self, Grab},
    rooted::RootedRead,
};

use crate::{
    cache::PathCache,
    codec::{ArchivedDir, Depth},
    data::{AData, ARef, AValue, Scalar},
    db::DbInner,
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
        EntryBlob,
        EntryBytes,
        Format,
        Head,
        INDEX_TABLE,
        META_TABLE,
    },
    entry::{Entry, EntryKind},
    error::AdbResult,
    index::{
        registry::{self, IndexEntry},
        scan::{self, RowVisitor},
        Names,
        Pattern,
        Span,
    },
    path::{APath, IntoArborPath, IntoLocation, IntoValuePath},
    tables::TableState,
    value::Value,
    AKey,
};

#[cfg(any(feature = "permissions", feature = "entry-timestamps"))]
use super::lock::lock;

#[cfg(feature = "permissions")]
use crate::{
    acl::{AclClass, Rights},
    error::AdbError,
    inode::{decode_meta, read_inode_bytes, Acl, Meta},
    perm::{self, Principal},
};

#[cfg(feature = "entry-timestamps")]
use crate::{
    inode::{read_timestamps, NodeTimestamps, INODES_TABLE},
    time::timestamp_now,
};

/// A read transaction over one table — a consistent, concurrent snapshot.
///
/// It keeps its database open for as long as it lives, as a handle does:
/// a function may hand out a snapshot of a database that it opened itself,
/// and a thread read on once every [`ArborDb`](crate::ArborDb) and every [`Table`](crate::Table) of it is dropped.
/// The file of the database stays locked meanwhile, and no [compaction](crate::ArborDb::compact) of it runs.
///
/// Each read takes the path of a file or a directory, or its [key](AKey), which leads to it wherever it is moved
/// ([`IntoLocation`]): [`key_of`](Self::key_of) tells the one, and [`path_of`](Self::path_of) the other.
/// A key that leads to nothing, since what had it is removed, is read as a path where nothing stands.
/// Under `permissions`, a read by a key asks for the rights that the read by the path does:
/// it fails with [`PermissionDenied`](crate::AdbError::PermissionDenied) where the principal may not go down
/// each directory that leads there, and never answers that nothing has the key.
///
/// By a key, a read finds the entry at once, whatever the depth. It has to find the directories that lead there
/// through a [view](Self::rooted), and, under `permissions`, for any user but the master one, as `path_of` does:
/// in a database that ArborDb 1.0 created, a pass over the whole table finds them.
///
/// Path resolution and hot reads of small a-nodes are amortized through the table's shared caches,
/// tagged with the snapshot's `generation` so a stale entry reads as a miss;
/// any other read borrows the engine's page in place, copying nothing.
/// A read that needs nothing but an a-node's kind — `kind`, `exists`, each child of an `ls` —
/// caches that kind alone, never the entry.
/// The value/filesystem read methods are thin wrappers over the shared `Grab` surface.
pub struct ReadTxn {
    /// The underlying engine read snapshot.
    txn:        ReadTransaction,
    /// The table this snapshot reads, with the caches that its snapshots share.
    table:      Arc<TableState>,
    /// The generation captured at snapshot start, tagging cache lookups.
    generation: u64,
    /// The data table, opened **lazily** on the first read that actually misses the
    /// caches and memoised for the snapshot's lifetime — so a fully cache-served read
    /// opens nothing, while a scan of N entities still opens it at most once. The
    /// inner `None` means the table has never been written.
    data_table: OnceLock<Option<ReadOnlyTable<u128, EntryBytes>>>,

    /// Access times recorded by content reads in this snapshot, keyed by a-node.
    /// Deposited into the database-wide log on drop.
    #[cfg(feature = "entry-timestamps")]
    access_log: Mutex<HashMap<AKey, i64>>,

    /// The identity this snapshot reads as; drives ACL enforcement on a protected DB.
    #[cfg(feature = "permissions")]
    principal: Arc<Principal>,

    /// Per-snapshot, per-principal memo of enforced path resolutions. A protected
    /// read cannot use the shared, principal-agnostic path cache, so without this it
    /// re-walks the tree — one inode decode, ACL check and MAC verify per segment —
    /// on every read. It is sound because a read snapshot's data and ACLs are fixed
    /// and this handle's principal never changes, so a path resolved (with its
    /// traversal authorized) once stays so for the snapshot's life.
    ///
    /// These per-snapshot memos (this map and the `access_ok`/`verified` sets below)
    /// are intentionally uncapped, unlike the shared, capacity-bounded [`PathCache`]
    /// LRUs: a read transaction is a bounded-lifetime snapshot, so they grow only with
    /// the distinct paths and a-nodes it actually touches and are freed in full when it
    /// drops. A read handle is therefore not meant to be held open indefinitely while
    /// walking unboundedly many distinct paths; a workload that does should scope its
    /// reads into shorter snapshots.
    #[cfg(feature = "permissions")]
    enforced_paths: Mutex<HashMap<APath, AKey>>,

    /// a-nodes this principal has been granted `Access` on in this snapshot — so a
    /// repeated read of the same target skips the ACL re-check.
    #[cfg(feature = "permissions")]
    access_ok: Mutex<HashSet<AKey>>,

    /// a-nodes whose stored blob has been integrity-verified in this snapshot — so a
    /// repeated read skips recomputing the (keyed-MAC or signature) tag. Keyed by
    /// `AKey` alone is sound: within one snapshot a key names one immutable blob.
    #[cfg(feature = "permissions")]
    verified: Mutex<HashSet<AKey>>,

    /// The `$inodes` table handle, opened lazily and memoised for the snapshot (like
    /// [`data_table`](Self::data_table)) so a protected read opens it at most once.
    #[cfg(feature = "permissions")]
    inodes_table: OnceLock<Option<ReadOnlyTable<&'static [u8], &'static [u8]>>>,

    /// The database-wide shared state, which keeps the database open for as long as this snapshot lives,
    /// even once every handle of it is gone.
    ///
    /// It must stay the last field, since fields are dropped in the order of their declaration.
    /// The engine closes the database once nothing holds this state any more:
    /// what then still reads this snapshot, its transaction or a table that it opened,
    /// would keep in the file the room of every value removed since the snapshot began.
    inner: Arc<DbInner>,
}

impl ReadTxn {
    pub(crate) fn new(
        txn: ReadTransaction,
        table: Arc<TableState>,
        inner: Arc<DbInner>,
        generation: u64,
        #[cfg(feature = "permissions")] principal: Arc<Principal>,
    ) -> AdbResult<Self> {
        Ok(Self {
            txn,
            table,
            generation,
            // Opened on first cache-missing access (see [`data`](Self::data)), so a
            // fully cache-served read never touches the engine's table registry.
            data_table: OnceLock::new(),
            #[cfg(feature = "entry-timestamps")]
            access_log: Mutex::new(HashMap::new()),
            #[cfg(feature = "permissions")]
            principal,
            #[cfg(feature = "permissions")]
            enforced_paths: Mutex::new(HashMap::new()),
            #[cfg(feature = "permissions")]
            access_ok: Mutex::new(HashSet::new()),
            #[cfg(feature = "permissions")]
            verified: Mutex::new(HashSet::new()),
            #[cfg(feature = "permissions")]
            inodes_table: OnceLock::new(),
            inner,
        })
    }

    /// The path and blob caches of the table.
    fn cache(&self) -> &PathCache {
        self.table.cache()
    }

    /// Whether a-node `akey` has already been `Access`-authorized for this principal
    /// in this snapshot (see [`access_ok`](Self::access_ok)).
    #[cfg(feature = "permissions")]
    fn access_memoed(&self, akey: AKey) -> bool {
        lock(&self.access_ok).contains(&akey)
    }

    /// Records that this principal holds `Access` on `akey` for this snapshot.
    #[cfg(feature = "permissions")]
    fn memo_access(&self, akey: AKey) {
        lock(&self.access_ok).insert(akey);
    }

    /// Whether a-node `akey`'s blob has already been integrity-verified in this
    /// snapshot (see [`verified`](Self::verified)).
    #[cfg(feature = "permissions")]
    fn verify_memoed(&self, akey: AKey) -> bool {
        lock(&self.verified).contains(&akey)
    }

    /// Records that `akey`'s blob has been integrity-verified for this snapshot.
    #[cfg(feature = "permissions")]
    fn memo_verified(&self, akey: AKey) {
        lock(&self.verified).insert(akey);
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

        if self.inner.is_read_only() {
            return;
        }

        #[cfg(feature = "permissions")]
        if self.principal.is_guest() {
            return;
        }

        let when = timestamp_now();

        lock(&self.access_log).extend(akeys.iter().map(|&akey| (akey, when)));
    }

    /// The data table handle, opened lazily on the first cache-missing access and
    /// memoised for the snapshot (see the [`data_table`](Self::data_table) field).
    /// `None` if the table has never been written. A warm read that never calls this
    /// opens no table at all.
    fn data(&self) -> AdbResult<Option<&ReadOnlyTable<u128, EntryBytes>>> {
        if let Some(slot) = self.data_table.get() {
            return Ok(slot.as_ref());
        }

        let opened = open_existing(&self.txn, data_def(self.table.id()))?;

        // On a race another thread may have set it first; keep whichever won.
        let _ = self.data_table.set(opened);

        Ok(self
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
        if let Some(blob) = self.cache().get_blob(self.generation, akey)? {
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
        let Some(page) = table.get(u128::from(akey))? else {
            return Ok(None);
        };

        if !self.cache().admits_blob(self.generation, page.value().len()) {
            return Ok(Some(EntryBlob::page(page)));
        }

        let blob = Arc::<[u8]>::from(page.value());
        self.cache().put_blob(self.generation, akey, Arc::clone(&blob))?;

        Ok(Some(EntryBlob::shared(blob)))
    }

    /// Hands `read` the entry of `akey` where it stands: the copy that the blob cache holds, or else the engine's page,
    /// of which it leaves no copy there. `None` if the a-node is absent.
    fn read_in_place<R>(&self, akey: AKey, read: impl FnOnce(&[u8]) -> AdbResult<R>) -> AdbResult<Option<R>> {
        if let Some(blob) = self.cache().get_blob(self.generation, akey)? {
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
        !matches!(self.principal.as_ref(), Principal::Unrestricted)
    }

    /// The per-a-node metadata table, opened lazily on first protected access and
    /// memoised for the snapshot. `None` if it does not exist yet (a database with no
    /// `$inodes` has no ACLs — every a-node reads as `None`).
    #[cfg(feature = "permissions")]
    fn inodes(&self) -> AdbResult<Option<&ReadOnlyTable<&'static [u8], &'static [u8]>>> {
        if let Some(slot) = self.inodes_table.get() {
            return Ok(slot.as_ref());
        }

        let opened = open_existing(&self.txn, INODES_TABLE)?;

        let _ = self.inodes_table.set(opened);

        Ok(self
            .inodes_table
            .get()
            .expect("the inode table slot was just set")
            .as_ref())
    }

    /// A-node `akey`'s decoded metadata (ACL + both integrity tags), served from the
    /// shared inode-bytes cache or read once from `$inodes` and then cached. The
    /// cached bytes are principal-independent; the ACL check and integrity verify that
    /// consume this still run per read on the reading principal. All-`None` if the
    /// a-node has no inode yet.
    #[cfg(feature = "permissions")]
    fn meta(&self, akey: AKey) -> AdbResult<Meta> {
        // Warm path: decode the cached bytes without touching the engine.
        if let Some(bytes) = self.cache().get_inode(self.generation, akey)? {
            return decode_meta(&bytes);
        }

        let Some(inodes) = self.inodes()? else {
            return Ok((None, None, None));
        };

        match read_inode_bytes(inodes, self.table.id(), akey)? {
            Some(bytes) => {
                let bytes = Arc::new(bytes);
                self.cache().put_inode(self.generation, akey, Arc::clone(&bytes))?;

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

        perm::access::authorize(&self.principal, akey, acl.as_ref(), needed)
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
        match self.principal.as_ref() {
            // An authenticated reader verifies the fast keyed MAC.
            Principal::User(session) => {
                // A blob MAC-verified earlier this generation needs no re-check:
                // within a generation the snapshot is immutable (redb MVCC), so the
                // same bytes would give the same result, and the MAC is keyed by the
                // database-global integrity key (so the outcome is principal-independent
                // and safe to share). The cache is empty after a reopen, so at-rest
                // tampering is still caught on the first read.
                if self.cache().get_mac_verified(self.generation, akey)? {
                    return Ok(());
                }

                let acl = acl.map_or_default(|acl| acl.encode());
                let expected = perm::integrity::mac_value(session.key(), self.table.id(), akey, blob, &acl);

                match mac {
                    Some(mac) if perm::integrity::ct_eq(&mac, &expected) => {
                        self.cache().put_mac_verified(self.generation, akey)?;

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
                let table = self.table.id();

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

    /// The tamper error naming this snapshot's table.
    #[cfg(feature = "permissions")]
    fn tampered(&self) -> AdbError {
        AdbError::Tampered(format!(
            "integrity check failed for an a-node in table '{}'",
            self.table.name()
        ))
    }

    /// Verifies a-node `akey`'s integrity tag over `blob` — the keyed MAC for an
    /// authenticated user, the signature for a guest. A no-op for an unrestricted
    /// handle (a non-protected database has no tags). The ACL and tag come from one
    /// (cache-served) inode decode.
    #[cfg(feature = "permissions")]
    fn verify_integrity(&self, akey: AKey, blob: &[u8]) -> AdbResult<()> {
        if matches!(self.principal.as_ref(), Principal::Unrestricted) {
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
        let mut akey = AKey::ROOT;
        for name in path.names() {
            // One (cache-served) inode fetch per directory: the ACL authorizes the
            // traversal and, with a tag, verifies the directory blob just below.
            let meta = if self.access_memoed(akey) && self.verify_memoed(akey) {
                None
            } else {
                let meta = self.meta(akey)?;
                perm::access::authorize(&self.principal, akey, meta.0.as_ref(), Rights::Access)?;

                Some(meta)
            };

            let Some(blob) = self.blob_at(table, akey)? else {
                return Ok(None);
            };

            // A tampered directory blob could redirect a name to another a-node, so
            // verify each directory descended through (for a keyed principal).
            if let Some((acl, mac, sig)) = meta {
                self.check_tag(akey, &blob, acl.as_ref(), mac, sig)?;
                self.memo_access(akey);
                self.memo_verified(akey);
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

        self.cache().put_path(self.generation, path.clone(), akey)?;

        Ok(Some(akey))
    }

    /// The key of the file or the directory at `path`, or `None` if nothing is there.
    ///
    /// It is the identity of what stands there, which it keeps where it is moved, and where another value is stored
    /// over that of the file. A copy has a key of its own, and so has what is stored where something else was removed.
    /// It means something in its table alone, and is no secret: it gives no right.
    ///
    /// It asks for the rights that a `load` does, and reads no value: it records no access under `entry-timestamps`.
    pub fn key_of(&self, path: impl IntoArborPath) -> AdbResult<Option<AKey>> {
        grab::key_of(self, path)
    }

    /// The path of the file or the directory that has `key`, or `None` if nothing has.
    ///
    /// Give it to any call of a [`WriteTxn`](crate::txn::WriteTxn) that writes, which takes a path alone.
    /// It asks for the rights that a `load` does, and reads no value: it records no access under `entry-timestamps`.
    ///
    /// It goes up from one directory to the next, looking in each one for the name of what it holds:
    /// in a database that ArborDb 1.0 created, it finds them by a pass over the whole table.
    pub fn path_of(&self, key: AKey) -> AdbResult<Option<APath>> {
        grab::path_of(self, key, &APath::root())
    }

    /// Loads a typed value from the file at `location`, or `None` if absent. Errors if
    /// `location` names a directory.
    pub fn load<T: AData>(&self, location: impl IntoLocation) -> AdbResult<Option<T>> {
        grab::load(self, location)
    }

    /// Loads a file stored at `location` into any [`serde::de::DeserializeOwned`] value,
    /// reading the value blob **directly** over the zero-copy codec — no intermediate
    /// [`Value`] tree — the counterpart of
    /// [`WriteTxn::store_serde_value`](crate::txn::WriteTxn::store_serde_value).
    /// `None` if absent; errors if `location` names a directory.
    ///
    /// Errors as well for a type that holds itself through options and newtypes alone,
    /// as a `struct Nest(Option<Box<Nest>>)` does, where it reads any value but a `Null`:
    /// it asks for that value again, and would never end.
    #[cfg(feature = "serde")]
    pub fn load_serde_value<T: serde::de::DeserializeOwned>(
        &self,
        location: impl IntoLocation,
    ) -> AdbResult<Option<T>> {
        grab::load_serde_value(self, location)
    }

    /// Loads the whole dynamic [`Value`] stored in the file at `location`, or `None` if
    /// there is nothing there. Errors if `location` names a directory.
    pub fn load_value(&self, location: impl IntoLocation) -> AdbResult<Option<Value>> {
        grab::load_value(self, location)
    }

    /// Opens a read accessor over the file at `location`, navigating its value blob
    /// zero-copy. `None` if the file is absent; errors if `location` names a directory.
    /// The accessor holds its own copy of the blob, so it may outlive the transaction.
    ///
    /// It checks the bytes that it reads, and no others: it may read a field of a value corrupted elsewhere,
    /// until its reads have taken several times the bytes of the value. It then checks the whole of it,
    /// and each of its reads fails from then on where the value is corrupted ([`Corrupt`](crate::AdbError::Corrupt)).
    pub fn fetch<A: ARef<'static>>(&self, location: impl IntoLocation) -> AdbResult<Option<A>> {
        grab::fetch(self, location)
    }

    /// Reads the scalar at `at` inside the file at `location`, navigating the value
    /// blob zero-copy. `None` if the file or the inner path is absent, or if the
    /// inner path does not land on a scalar leaf.
    pub fn get(&self, location: impl IntoLocation, at: impl IntoValuePath) -> AdbResult<Option<Scalar>> {
        grab::get(self, location, at)
    }

    /// Reads a typed scalar at `at` inside the file at `location`.
    pub fn get_as<V: AValue>(&self, location: impl IntoLocation, at: impl IntoValuePath) -> AdbResult<Option<V>> {
        grab::get_as(self, location, at)
    }

    /// The filesystem kind (file or directory) at `location`, or `None` if absent.
    pub fn kind(&self, location: impl IntoLocation) -> AdbResult<Option<EntryKind>> {
        grab::kind(self, location)
    }

    /// Whether a file or directory exists at `location`.
    pub fn exists(&self, location: impl IntoLocation) -> AdbResult<bool> {
        grab::exists(self, location)
    }

    /// Lists the direct children of the directory at `location`, each with its name, its kind
    /// and its key, in name order. Errors if `location` names a file, or if nothing is there.
    pub fn ls(&self, location: impl IntoLocation) -> AdbResult<Vec<Entry>> {
        grab::ls(self, location)
    }

    /// The created / modified / accessed timestamps of the a-node at `location`, or
    /// `None` if the a-node is absent or has no recorded metadata yet (for instance
    /// an a-node last written by a binary built without `entry-timestamps`).
    ///
    /// The `accessed` field reflects committed access times; a read in the current
    /// snapshot is buffered and persisted later (see the crate docs), so it may lag.
    #[cfg(feature = "entry-timestamps")]
    pub fn times(&self, location: impl IntoLocation) -> AdbResult<Option<NodeTimestamps>> {
        grab::times(self, location)
    }

    /// The [`Rights`] the file or directory at `location` grants `class`.
    ///
    /// Returns [`Rights::None`] when the a-node has no ACL (a non-protected database,
    /// the special root, or a node predating protection) or when a
    /// [`Group`](AclClass::Group) names one the a-node is not in. Errors with
    /// [`ValueNotFound`](AdbError::ValueNotFound) if nothing exists at the path that `location` is,
    /// and with [`KeyNotFound`](AdbError::KeyNotFound) if nothing has the key. Read
    /// the owner's name and the group list with [`owner`](Self::owner) and
    /// [`groups`](Self::groups).
    #[cfg(feature = "permissions")]
    pub fn get_acl(&self, location: impl IntoLocation, class: AclClass) -> AdbResult<Rights> {
        grab::get_acl(self, location, class)
    }

    /// The name of the owner of the file or directory at `location`, or `None` if the
    /// a-node is absent or has no ACL. Falls back to the numeric id if the owning user
    /// is no longer in the store.
    #[cfg(feature = "permissions")]
    pub fn owner(&self, location: impl IntoLocation) -> AdbResult<Option<String>> {
        grab::owner(self, location)
    }

    /// The names of the groups the file or directory at `location` belongs to, sorted;
    /// empty when the a-node is absent, has no ACL, or is in no group.
    #[cfg(feature = "permissions")]
    pub fn groups(&self, location: impl IntoLocation) -> AdbResult<Vec<String>> {
        grab::groups(self, location)
    }

    /// Finds the entities an index points at, recomposing each as a `T`.
    ///
    /// `values` are matched against the index's leading columns (in column order):
    /// the full set is an exact lookup, fewer is a prefix lookup, and an empty
    /// slice matches every indexed entity. Results come back in index order
    /// (ascending by the encoded key, honoring each column's ASC/DESC). For a range, a limit,
    /// reverse order or a subtree scope use [`query`](Self::query). Errors with
    /// [`IndexNotFound`](crate::AdbError::IndexNotFound) for an unknown index and
    /// [`IndexArity`](crate::AdbError::IndexArity) for more values than the index has columns.
    ///
    /// Under `entry-timestamps`, it records the read of each value it recomposes as an access of its file,
    /// as a `load` does, and records none of an entity it skips: a directory that the pattern of the index matches,
    /// or, under `permissions`, a file its principal may not read, or may not reach by its path.
    pub fn find<T: AData>(&self, index: &str, values: &[Scalar]) -> AdbResult<Vec<T>> {
        self.query(index).prefixed(values).run()
    }

    /// Starts an [`IndexQuery`] against `index` — a builder for prefix matches, ranges, limits,
    /// reverse order, and subtree scoping, that also returns the paths of what it finds,
    /// the values of the columns there, or how many entities they are, with no value loaded.
    pub fn query(&self, index: &str) -> IndexQuery<'_> {
        IndexQuery::new(QueryTxn::Read(self), index, APath::root())
    }

    /// A view of this transaction whose access paths are relative to `root`.
    /// By a [key](AKey), it finds what stands at `root`, or below it, and nothing else.
    pub fn rooted(&self, root: impl IntoArborPath) -> AdbResult<RootedRead<'_>> {
        Ok(RootedRead::new(self, root.into_arbor_path()?))
    }
}

/// Each entry is read in place: a search that goes through many directories takes no other entry out of the caches.
impl Directories for ReadTxn {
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

impl Grab for ReadTxn {
    fn resolve(&self, path: &APath) -> AdbResult<Option<AKey>> {
        // A protected database resolves with per-directory access checks and cannot
        // use the (principal-agnostic) shared path cache, so it needs the table first.
        #[cfg(feature = "permissions")]
        if self.enforced() {
            // A resolution memoed earlier this snapshot skips the re-walk and its
            // per-segment inode reads, ACL checks and MAC verifies.
            if let Ok(memo) = self.enforced_paths.lock()
                && let Some(&akey) = memo.get(path)
            {
                return Ok(Some(akey));
            }

            let Some(table) = self.data()? else {
                return Ok(path.is_root().then_some(AKey::ROOT));
            };

            let resolved = self.resolve_enforced(table, path)?;
            if let Some(akey) = resolved
                && let Ok(mut memo) = self.enforced_paths.lock()
            {
                memo.insert(path.clone(), akey);
            }

            return Ok(resolved);
        }

        // Warm path: a cached resolution is returned without opening the data table.
        if let Some(akey) = self.cache().get_path(self.generation, path)? {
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
        if let Some(blob) = self.cache().get_blob(self.generation, akey)? {
            return Ok(Some(EntryBlob::shared(blob)));
        }

        match self.data()? {
            Some(table) => self.read_blob(table, akey),
            None => Ok(None),
        }
    }

    fn entry_kind(&self, akey: AKey) -> AdbResult<Option<EntryKind>> {
        // Warm path: a kind the caches hold, on its own or as the tag of a cached copy, opens no table.
        if let Some(kind) = self.cache().get_kind(self.generation, akey)? {
            return Ok(Some(kind));
        }

        if let Some(blob) = self.cache().get_blob(self.generation, akey)? {
            return Ok(Some(get_entry_kind(&blob)?));
        }

        // A miss reads the tag in place, out of the engine's page, and caches the kind alone, never the entry.
        let Some(table) = self.data()? else {
            return Ok(None);
        };

        let kind = fetch_entry_kind(table, akey)?;
        if let Some(kind) = kind {
            self.cache().put_kind(self.generation, akey, kind)?;
        }

        Ok(kind)
    }

    fn format(&self) -> &'static dyn Format {
        self.inner.format()
    }

    fn root_depth(&self) -> Depth {
        self.inner.root_depth()
    }

    fn lookup_index(&self, index: &str) -> AdbResult<Option<IndexEntry>> {
        let meta = self.txn.open_table(META_TABLE)?;

        registry::lookup(&meta, self.table.id(), index)
    }

    fn scan_index(&self, rows: &Span, backward: bool, visit: &mut RowVisitor<'_>) -> AdbResult<()> {
        let Some(index_table) = open_existing(&self.txn, INDEX_TABLE)? else {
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
        &self.principal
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

        if self.access_memoed(akey) {
            return Ok(());
        }

        self.authorize_target(akey, needed)?;
        self.memo_access(akey);

        Ok(())
    }

    #[cfg(feature = "permissions")]
    fn verifies(&self, _akey: AKey) -> bool {
        // A snapshot holds nothing of its own: a reader with a key checks every a-node.
        !matches!(self.principal.as_ref(), Principal::Unrestricted)
    }

    #[cfg(feature = "permissions")]
    fn verify(&self, akey: AKey, blob: &[u8]) -> AdbResult<()> {
        // An unrestricted handle has nothing to verify (and no memo to keep).
        if !self.verifies(akey) {
            return Ok(());
        }

        if self.verify_memoed(akey) {
            return Ok(());
        }

        self.verify_integrity(akey, blob)?;
        self.memo_verified(akey);

        Ok(())
    }

    #[cfg(feature = "permissions")]
    fn acl_of(&self, akey: AKey) -> AdbResult<Option<Acl>> {
        let (acl, ..) = self.meta(akey)?;

        Ok(acl)
    }

    #[cfg(feature = "permissions")]
    fn gid_of(&self, group: &str) -> AdbResult<Option<u32>> {
        let meta = self.txn.open_table(META_TABLE)?;

        perm::store::gid_of(&meta, group)
    }

    #[cfg(feature = "permissions")]
    fn user_name(&self, uid: u32) -> AdbResult<Option<String>> {
        let meta = self.txn.open_table(META_TABLE)?;

        perm::store::name_of_user(&meta, uid)
    }

    #[cfg(feature = "permissions")]
    fn group_name(&self, gid: u32) -> AdbResult<Option<String>> {
        let meta = self.txn.open_table(META_TABLE)?;

        perm::store::name_of_group(&meta, gid)
    }

    #[cfg(feature = "entry-timestamps")]
    fn record_accesses(&self, akeys: &[AKey]) {
        self.buffer_access(akeys);
    }

    #[cfg(feature = "entry-timestamps")]
    fn timestamps_of(&self, akey: AKey) -> AdbResult<Option<NodeTimestamps>> {
        let Some(inodes) = open_existing(&self.txn, INODES_TABLE)? else {
            return Ok(None);
        };

        read_timestamps(&inodes, self.table.id(), akey)
    }
}

#[cfg(feature = "entry-timestamps")]
impl Drop for ReadTxn {
    /// Deposits this snapshot's buffered access times into the database-wide log,
    /// to be persisted on the next committed write or explicit flush.
    fn drop(&mut self) {
        let times = std::mem::take(&mut *lock(&self.access_log));

        self.inner.deposit_access(self.table.id(), times);
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use crate::{cache::BlobCacheLimits, data::Scalar, entry::EntryKind, path::APath, value::Value, ArborDb};

    /// A file holding `id` and a list of `len` integers — too large for the default
    /// blob cache once `len` reaches about five thousand.
    fn numbers(id: i64, len: i64) -> Value {
        Value::Node(BTreeMap::from([
            (String::from("id"), Value::Leaf(Scalar::I64(id))),
            (
                String::from("xs"),
                Value::List((0..len).map(|x| Value::Leaf(Scalar::I64(x))).collect()),
            ),
        ]))
    }

    #[test]
    fn a_large_entry_is_read_in_place_and_never_cached() {
        let db = ArborDb::create_in_memory().unwrap();
        let table = db.open_table("t").unwrap();

        let w = table.write().unwrap();
        w.store_value("big", &numbers(1, 10_000)).unwrap();
        w.commit().unwrap();

        let r = table.read().unwrap();
        for _ in 0..3 {
            assert_eq!(r.get_as::<i64>("big", "id").unwrap(), Some(1));
            assert_eq!(r.get_as::<i64>("big", "xs[9999]").unwrap(), Some(9_999));
        }

        // Only the root directory, which the path walked through, is held.
        let (count, weight) = r.cache().blob_usage();
        assert_eq!(count, 1);
        assert!(weight < BlobCacheLimits::weight(64), "{weight} bytes cached");
    }

    #[test]
    fn a_raised_entry_limit_caches_a_large_entry() {
        let db = ArborDb::builder()
            .blob_cache_max_entry_size(1024 * 1024)
            .create_in_memory()
            .unwrap();
        let table = db.open_table("t").unwrap();

        let w = table.write().unwrap();
        w.store_value("big", &numbers(1, 10_000)).unwrap();
        w.commit().unwrap();

        let r = table.read().unwrap();
        for _ in 0..3 {
            assert_eq!(r.get_as::<i64>("big", "id").unwrap(), Some(1));
            assert_eq!(r.get_as::<i64>("big", "xs[9999]").unwrap(), Some(9_999));
        }

        // The root directory and the large entry, copied once.
        let (count, weight) = r.cache().blob_usage();
        assert_eq!(count, 2);
        assert!(weight > 100_000, "{weight} bytes cached");
    }

    #[test]
    fn a_zero_limit_caches_no_entry() {
        let mut no_entry = ArborDb::builder();
        no_entry.blob_cache_max_entry_size(0);

        let mut no_room = ArborDb::builder();
        no_room.blob_cache_size(0);

        for builder in [no_entry, no_room] {
            let db = builder.create_in_memory().unwrap();
            let table = db.open_table("t").unwrap();

            let w = table.write().unwrap();
            w.store_value("small", &numbers(1, 4)).unwrap();
            w.commit().unwrap();

            let r = table.read().unwrap();
            for _ in 0..3 {
                assert_eq!(r.get_as::<i64>("small", "xs[3]").unwrap(), Some(3));
            }

            // Every read borrowed the engine's page; the paths are still cached.
            assert_eq!(r.cache().blob_usage(), (0, 0));
            assert!(
                r.cache()
                    .get_path(r.generation, &APath::parse("small").unwrap())
                    .unwrap()
                    .is_some()
            );
        }
    }

    #[test]
    fn the_caches_hold_a_single_generation_across_commits() {
        let db = ArborDb::create_in_memory().unwrap();
        let table = db.open_table("t").unwrap();

        for round in 0..20 {
            let w = table.write().unwrap();
            w.store_value(format!("v{round}").as_str(), &numbers(round, 4)).unwrap();
            w.commit().unwrap();

            let r = table.read().unwrap();
            assert_eq!(r.get_as::<i64>("v0", "id").unwrap(), Some(0));
            assert_eq!(r.get_as::<i64>("v0", "xs[3]").unwrap(), Some(3));

            // This generation's entries alone: the root directory and `v0`, once each.
            assert_eq!(r.cache().blob_usage().0, 2);
            assert_eq!(r.cache().blob_generation(), r.generation);
        }
    }

    #[test]
    fn a_snapshot_older_than_a_commit_neither_reads_nor_fills_the_caches() {
        let db = ArborDb::create_in_memory().unwrap();
        let table = db.open_table("t").unwrap();

        let w = table.write().unwrap();
        w.store_value("a", &numbers(1, 4)).unwrap();
        w.commit().unwrap();

        let old = table.read().unwrap();
        assert_eq!(old.get_as::<i64>("a", "id").unwrap(), Some(1));
        assert_eq!(old.cache().blob_usage().0, 2);

        let w = table.write().unwrap();
        w.store_value("a", &numbers(2, 4)).unwrap();
        w.commit().unwrap();

        // The commit retired everything the old snapshot cached, and the caches turn it
        // away from then on: it reads its own pages, caching nothing.
        assert_eq!(old.cache().blob_usage(), (0, 0));
        assert_eq!(old.get_as::<i64>("a", "id").unwrap(), Some(1));
        assert_eq!(old.cache().blob_usage(), (0, 0));

        let new = table.read().unwrap();
        assert_eq!(new.get_as::<i64>("a", "id").unwrap(), Some(2));
        assert_eq!(new.cache().blob_usage().0, 2);

        // Neither snapshot sees the other's version.
        assert_eq!(old.get_as::<i64>("a", "id").unwrap(), Some(1));
        assert_eq!(new.get_as::<i64>("a", "id").unwrap(), Some(2));
    }

    #[test]
    fn a_table_that_is_deleted_leaves_nothing_in_its_caches() {
        let db = ArborDb::create_in_memory().unwrap();
        let table = db.open_table("t").unwrap();

        let w = table.write().unwrap();
        w.store_value("a", &numbers(1, 4)).unwrap();
        w.commit().unwrap();

        let old = table.read().unwrap();
        assert_eq!(old.get_as::<i64>("a", "id").unwrap(), Some(1));
        assert_eq!(old.cache().blob_usage().0, 2);

        // No name leads to the table any more, but the snapshot keeps its caches alive, and reads its own pages.
        assert!(db.delete_table("t").unwrap());
        assert_eq!(old.cache().blob_usage(), (0, 0));
        assert_eq!(old.get_as::<i64>("a", "id").unwrap(), Some(1));
        assert_eq!(old.cache().blob_usage(), (0, 0));
    }

    #[test]
    fn a_listing_caches_the_kinds_of_its_children_but_not_their_entries() {
        let db = ArborDb::create_in_memory().unwrap();
        let table = db.open_table("t").unwrap();

        // Eight files of about 13 KiB each, well within the blob cache's limit.
        let w = table.write().unwrap();
        for i in 0..8 {
            w.store_value(format!("d/{i}").as_str(), &numbers(i, 1_000)).unwrap();
        }
        w.commit().unwrap();

        let r = table.read().unwrap();
        assert_eq!(r.ls("d").unwrap().len(), 8);

        // The blob cache holds the root, walked through, and `d`, listed: none of the files,
        // whose kinds alone the kind cache holds.
        assert_eq!(r.cache().blob_usage().0, 2);
        assert_eq!(r.cache().kind_count(), 8);

        // `kind` and `exists` read a file's kind there, and copy no entry either.
        assert_eq!(r.kind("d/0").unwrap(), Some(EntryKind::File));
        assert!(r.exists("d/7").unwrap());
        assert_eq!(r.cache().blob_usage().0, 2);
        assert_eq!(r.cache().kind_count(), 8);

        // A new snapshot of the same generation finds the path and the kind cached: it opens no table at all.
        let again = table.read().unwrap();
        assert_eq!(again.kind("d/0").unwrap(), Some(EntryKind::File));
        assert!(again.data_table.get().is_none());
    }

    #[test]
    fn the_kind_of_a_cached_entry_is_read_from_its_copy() {
        let db = ArborDb::create_in_memory().unwrap();
        let table = db.open_table("t").unwrap();

        let w = table.write().unwrap();
        w.store_value("f", &numbers(1, 4)).unwrap();
        w.commit().unwrap();

        // Reading the file copies it into the blob cache, beside the root.
        let r = table.read().unwrap();
        assert_eq!(r.get_as::<i64>("f", "id").unwrap(), Some(1));
        assert_eq!(r.cache().blob_usage().0, 2);

        // Its kind is then read from that copy, without opening the table, and is not cached on its own.
        let again = table.read().unwrap();
        assert_eq!(again.kind("f").unwrap(), Some(EntryKind::File));
        assert!(again.data_table.get().is_none());
        assert_eq!(again.cache().kind_count(), 0);
    }

    #[test]
    fn a_snapshot_older_than_a_commit_neither_reads_nor_fills_the_cached_kinds() {
        let db = ArborDb::create_in_memory().unwrap();
        let table = db.open_table("t").unwrap();

        let w = table.write().unwrap();
        w.store_value("a", &numbers(1, 4)).unwrap();
        w.commit().unwrap();

        let old = table.read().unwrap();
        assert!(old.exists("a").unwrap());
        assert_eq!(old.cache().kind_count(), 1);

        let w = table.write().unwrap();
        w.store_value("b", &numbers(2, 4)).unwrap();
        w.commit().unwrap();

        // The commit retired the kind the old snapshot cached, and the caches turn it away from then on:
        // it reads its own pages, caching nothing.
        assert_eq!(old.cache().kind_count(), 0);
        assert!(old.exists("a").unwrap());
        assert!(!old.exists("b").unwrap());
        assert_eq!(old.cache().kind_count(), 0);

        let new = table.read().unwrap();
        assert!(new.exists("a").unwrap());
        assert!(new.exists("b").unwrap());
        assert_eq!(new.cache().kind_count(), 2);
    }

    #[test]
    fn the_root_of_a_table_never_written_has_no_kind() {
        let db = ArborDb::create_in_memory().unwrap();
        let table = db.open_table("t").unwrap();

        let r = table.read().unwrap();
        assert_eq!(r.kind("").unwrap(), None);
        assert!(!r.exists("").unwrap());
        assert!(r.ls("").unwrap().is_empty());
        assert_eq!(r.cache().kind_count(), 0);
    }
}
