//! The opaque write transaction: serialized mutation of one table.

use super::{
    context::{table, Context},
    grab::{self, Grab},
    rooted::RootedWrite,
    IndexQuery,
};

use crate::{
    access::{MutCursor, Writer},
    codec::decode,
    data::{AData, AMut, ARef, AValue, Scalar},
    db::DbInner,
    durability::Durability,
    engine::{data_def, entry_split, fetch_entry_kind, read_entry, Entry, EntryKind, INDEX_TABLE, META_TABLE},
    error::{AdbError, AdbResult},
    index::{
        maintenance,
        registry::{self, IndexEntry},
        requirement,
        scan,
        Pattern,
    },
    path::{APath, IntoArborPath, IntoValuePath, VPath},
    value::Value,
    AKey,
};

use redb::WriteTransaction;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};

#[cfg(feature = "entry-timestamps")]
use crate::{
    inode::{self, read_timestamps, NodeTimestamps, INODES_TABLE},
    time::timestamp_now,
};

#[cfg(feature = "permissions")]
use crate::{
    acl::{AclClass, Rights},
    codec::ArchivedDir,
    engine::EntryBytes,
    inode::{read_acl, read_meta, Acl},
    perm::{self, Principal},
};

#[cfg(feature = "permissions")]
use redb::ReadableTable;

use super::context::WriteBuffer;

use crate::{codec::encode_dir, engine::dir_entry};

/// Deletes every value owned by `uid` in `table`, within `txn`, bypassing ACL
/// checks (the caller must already be an authorized administrator). Used by user
/// removal so that no value is left orphaned.
#[cfg(feature = "permissions")]
pub(crate) fn reap_owned_in(txn: &WriteTransaction, table: &str, uid: u32, principal: &Principal) -> AdbResult<()> {
    let mut data = txn.open_table(data_def(table))?;
    let mut inodes = txn.open_table(INODES_TABLE)?;
    // Reaping writes straight through the engine (buffering off), so each unlink and
    // re-seal lands at once.
    let dirs = WriteBuffer::new(false);
    let mut ctx = Context::new(&mut data, &mut inodes, table, principal, &dirs);

    ctx.reap_owned(uid)
}

/// A write transaction over one table. Changes become durable on [`commit`](WriteTxn::commit).
pub struct WriteTxn {
    /// The underlying engine write transaction.
    txn:   WriteTransaction,
    /// The table this transaction writes. An `Arc<str>` so a transaction start clones
    /// a pointer, not the string bytes.
    table: Arc<str>,
    /// The database-wide shared state (for the generation bump on commit).
    inner: Arc<DbInner>,

    /// The write-back cache of dirty directories, flushed (and, under `permissions`,
    /// sealed) at commit. Buffering is on only for an index-free database (so index
    /// maintenance always reads current state); it turns a bulk load under one parent
    /// into O(N) — and, under `permissions`, signs each touched directory once at
    /// commit instead of on every child link.
    dirs: WriteBuffer,

    /// This transaction's durability level, applied to the engine commit. Defaults
    /// to [`Durability::Immediate`]; set it with [`with_durability`](Self::with_durability).
    durability: Durability,

    /// Whether this transaction wrote a unique-index entry keeping its `Null`
    /// distinct, so its commit must record that the database requires the
    /// `unique-nulls-distinct` feature.
    keeps_null_distinct: AtomicBool,

    /// The identity performing the writes; drives ACL enforcement.
    #[cfg(feature = "permissions")]
    principal: Arc<Principal>,
}

impl WriteTxn {
    pub(crate) fn new(
        txn: WriteTransaction,
        table: Arc<str>,
        inner: Arc<DbInner>,
        #[cfg(feature = "permissions")] principal: Arc<Principal>,
    ) -> Self {
        // Buffer directory writes only when no index needs the engine kept current.
        let dirs = WriteBuffer::new(!inner.has_any_index());

        Self {
            txn,
            table,
            inner,
            dirs,
            durability: Durability::Immediate,
            keeps_null_distinct: AtomicBool::new(false),
            #[cfg(feature = "permissions")]
            principal,
        }
    }

    /// Sets this transaction's [`Durability`], returned for chaining:
    /// `table.write()?.with_durability(Durability::None)`. The default is
    /// [`Durability::Immediate`] (full crash-durability); relaxing it trades the
    /// crash-survival of the most recent commits for a faster [`commit`](Self::commit).
    pub fn with_durability(mut self, durability: Durability) -> Self {
        self.durability = durability;

        self
    }

    /// Resolves `path` and reads the resolved a-node's kind through a **single** data
    /// table handle — the buffer-aware walk plus a kind probe — so `fetch_mut` opens
    /// the data table once rather than twice. A buffered a-node is always a directory.
    ///
    /// The walk performs no access checks; under `permissions` it is used only to find
    /// a file's identity and kind, and the enforced re-resolution on the write itself
    /// (see [`put_scalar_into`](super::context::table::put_scalar_into)) is what checks
    /// the ACLs.
    fn resolve_with_kind(&self, path: &APath) -> AdbResult<(Option<AKey>, Option<EntryKind>)> {
        let data = self.txn.open_table(data_def(&self.table))?;

        let Some(akey) = self.resolve_buffered(&data, path)? else {
            return Ok((None, None));
        };

        let kind = if self.dirs.dirty() && self.dirs.read(|dirs| dirs.contains_key(&akey)) {
            Some(EntryKind::Dir)
        } else {
            fetch_entry_kind(&data, akey)?
        };

        Ok((Some(akey), kind))
    }

    /// Resolves `path` for a read on this transaction, consulting the write-back
    /// cache per directory so the walk sees this transaction's own buffered links
    /// before the (stale-until-flush) engine. Performs no access checks — the enforced
    /// walk is [`resolve_enforced`](Self::resolve_enforced).
    fn resolve_buffered<R>(&self, data: &R, path: &APath) -> AdbResult<Option<AKey>>
    where
        R: redb::ReadableTable<u128, crate::engine::EntryBytes>, {
        let mut akey = AKey::ROOT;
        for name in path.names() {
            // A buffered parent is authoritative; otherwise walk the engine.
            let next = if self.dirs.dirty()
                && let Some(found) = self
                    .dirs
                    .read(|dirs| dirs.get(&akey).map(|children| children.get(name.as_str()).copied()))
            {
                found
            } else {
                crate::engine::child_of(data, akey, name.as_str())?
            };

            match next {
                Some(child) => akey = child,
                None => return Ok(None),
            }
        }

        Ok(Some(akey))
    }

    /// Stores a typed value as a file at `path`, creating parent directories as
    /// needed and replacing whatever was there. The value is decomposed into an
    /// in-memory tree, then encoded to one blob.
    pub fn store<T: AData>(&self, path: impl IntoArborPath, value: &T) -> AdbResult<()> {
        // Encode straight into the value blob through the typed direct encoder,
        // bypassing the intermediate `Value` tree and its second walk.
        let path = path.into_arbor_path()?;
        let blob = crate::data::encode_data(value)?;

        self.store_blob_at(&path, &blob)
    }

    /// Stores any [`serde::Serialize`] value as a file at `path`, encoding it
    /// **straight into the value blob** — no intermediate [`Value`] tree. It is stored
    /// natively (indexable and navigable by `VPath`, exactly like a value built through
    /// [`store`](Self::store)). Read it back with
    /// [`ReadTxn::load_serde_value`](crate::txn::ReadTxn::load_serde_value).
    #[cfg(feature = "serde")]
    pub fn store_serde_value<T: serde::Serialize + ?Sized>(
        &self,
        path: impl IntoArborPath,
        value: &T,
    ) -> AdbResult<()> {
        let path = path.into_arbor_path()?;
        let blob = crate::serde::to_blob(value)?;

        self.store_blob_at(&path, &blob)
    }

    /// Stores a dynamic [`Value`] as a file at `path`, creating parent directories
    /// as needed. Replaces whatever was there: a file overwrite keeps the a-node's
    /// identity; a directory is removed with its whole subtree first.
    pub fn store_value(&self, path: impl IntoArborPath, value: &Value) -> AdbResult<()> {
        self.store_value_at(&path.into_arbor_path()?, value)
    }

    /// Stores `value` as a file at an already-parsed access path.
    pub(crate) fn store_value_at(&self, path: &APath, value: &Value) -> AdbResult<()> {
        if path.is_root() {
            return Err(AdbError::CannotAccess(String::from("cannot store a file at the root")));
        }

        self.reindex_around(std::slice::from_ref(path), |ctx| {
            table::store_value_into(ctx, path, value)
        })
    }

    /// Stores an already-encoded value blob at an already-parsed access path — the
    /// shared tail of the typed direct encoder ([`store`](Self::store)) and the direct
    /// Serde write path, both of which skip the intermediate [`Value`].
    pub(crate) fn store_blob_at(&self, path: &APath, value_blob: &[u8]) -> AdbResult<()> {
        if path.is_root() {
            return Err(AdbError::CannotAccess(String::from("cannot store a file at the root")));
        }

        self.reindex_around(std::slice::from_ref(path), |ctx| {
            table::store_blob_into(ctx, path, value_blob)
        })
    }

    /// Sets the scalar at `at` inside the file at `path`. When the new scalar encodes
    /// to the same width as the one already there, the blob is patched in place — no
    /// decode, no re-encode — otherwise the value is decoded, updated, and re-encoded.
    /// Registered indexes are maintained across either path.
    ///
    /// `hint` is an a-node key the caller already resolved for `path`, paired with the
    /// transaction's structural-change count at that moment — a mutable accessor from
    /// [`fetch_mut`](Self::fetch_mut) supplies one so the common in-place patch skips
    /// re-walking the directory tree; it is trusted only while that count is unchanged,
    /// so an interleaved relink of `path` drops it (see [`table::put_scalar_into`]).
    pub(crate) fn put_scalar_at(
        &self,
        path: &APath,
        hint: Option<(AKey, u64)>,
        at: &VPath,
        scalar: Scalar,
    ) -> AdbResult<()> {
        self.reindex_around(std::slice::from_ref(path), |ctx| {
            table::put_scalar_into(ctx, path, hint, at, &scalar)
        })
    }

    /// The transaction's structural-change count — every `name → child` relink bumps
    /// it. A mutable accessor from [`fetch_mut`](Self::fetch_mut) captures it when
    /// opened and passes its key hint to the in-place scalar patch only while the count
    /// is unchanged, so an interleaved `mv`/`rm`/`store` makes the write re-resolve the
    /// path instead of trusting a hint the relink may have repointed.
    pub(crate) fn structure_epoch(&self) -> u64 {
        self.dirs.structure_epoch()
    }

    /// Opens a mutable accessor over the file at `path`, or `None` if absent. A scalar
    /// overwrite through the accessor that keeps the leaf's byte width patches the blob
    /// in place (no decode, no re-encode); a structural change still rewrites it. The
    /// accessor borrows the transaction, so drop it before `commit`.
    pub fn fetch_mut<'t, A: AMut<'t>>(&'t self, path: impl IntoArborPath) -> AdbResult<Option<A>> {
        let apath = path.into_arbor_path()?;

        // Presence check without decoding the value — resolve the a-node and read its
        // kind alone. The resolved key is handed to the cursor as a hint, so an
        // in-place scalar patch through it need not walk the directory tree again.
        //
        // The resolution is cache-aware, so a file stored earlier in this same
        // transaction — its parent directory still buffered, not yet in the engine —
        // is found here too. Under `permissions` it performs no access checks; the
        // enforced re-resolution on the write itself is what checks the ACLs.
        let (resolved, kind) = self.resolve_with_kind(&apath)?;

        let akey = match (resolved, kind) {
            (Some(akey), Some(EntryKind::File)) => akey,
            (Some(_), Some(EntryKind::Dir)) => {
                return Err(AdbError::CannotAccess(format!("'{apath}' is a directory, not a file")));
            }
            _ => return Ok(None),
        };

        // Capture the structural-change count now, so a scalar patch through the cursor
        // trusts its `akey` hint only while no interleaved relink has repointed `apath`.
        let epoch = self.structure_epoch();
        let cursor: Arc<dyn Writer + 't> = Arc::new(MutCursor::open(self, apath, akey, epoch));

        Ok(Some(A::open(cursor, VPath::root())))
    }

    /// Verifies a-node `akey`'s integrity tag over `entry` and its current ACL, so a
    /// writer's own read-back (through [`load_value_at`](Self::load_value_at) and the
    /// mutable accessor) detects a blob altered outside the library rather than
    /// silently returning — or re-sealing over — it. A no-op unless this handle is an
    /// authenticated user holding the integrity key.
    #[cfg(feature = "permissions")]
    fn verify_entry(&self, akey: AKey, entry: &[u8]) -> AdbResult<()> {
        if !matches!(self.principal.as_ref(), Principal::User(_)) {
            return Ok(());
        }

        let inodes = self.txn.open_table(INODES_TABLE)?;

        self.verify_with(&inodes, akey, entry)
    }

    /// Checks `akey`'s keyed MAC over `entry`, given its ACL and MAC the caller has
    /// **already decoded**. A no-op unless this handle is an authenticated user — the
    /// only writer that holds the key (a guest cannot write).
    #[cfg(feature = "permissions")]
    fn check_mac(&self, akey: AKey, entry: &[u8], acl: Option<&Acl>, mac: Option<[u8; 32]>) -> AdbResult<()> {
        let Principal::User(session) = self.principal.as_ref() else {
            return Ok(());
        };

        let acl = acl.map(|acl| acl.encode()).unwrap_or_default();
        let expected = perm::integrity::mac_value(session.key(), &self.table, akey, entry, &acl);

        match mac {
            Some(mac) if perm::integrity::ct_eq(&mac, &expected) => Ok(()),
            _ => Err(AdbError::Tampered(format!(
                "integrity check failed for an a-node in table '{}'",
                self.table
            ))),
        }
    }

    /// Verifies `akey`'s keyed MAC over `entry`, reading its ACL and MAC from an
    /// already-open `$inodes` handle in a **single** decode (a write transaction
    /// refuses a second open of the same table, so the handle is threaded through).
    /// A no-op unless this handle is an authenticated user.
    #[cfg(feature = "permissions")]
    fn verify_with<R>(&self, inodes: &R, akey: AKey, entry: &[u8]) -> AdbResult<()>
    where
        R: ReadableTable<&'static [u8], &'static [u8]>, {
        if !matches!(self.principal.as_ref(), Principal::User(_)) {
            return Ok(());
        }

        let (acl, mac, _sig) = read_meta(inodes, &self.table, akey)?;

        self.check_mac(akey, entry, acl.as_ref(), mac)
    }

    /// Whether ACL enforcement applies — a protected database written as an
    /// authenticated user, not an unrestricted handle. (A guest cannot write.)
    #[cfg(feature = "permissions")]
    fn enforced(&self) -> bool {
        !matches!(self.principal.as_ref(), Principal::Unrestricted)
    }

    /// Resolves `path` over the write transaction's own tables with an `Access`
    /// check (and integrity verify) on every directory traversed. `None` if a
    /// component along the way is missing.
    #[cfg(feature = "permissions")]
    fn resolve_enforced<R>(&self, data: &R, path: &APath) -> AdbResult<Option<AKey>>
    where
        R: ReadableTable<u128, EntryBytes>, {
        let inodes = self.txn.open_table(INODES_TABLE)?;

        let mut akey = AKey::ROOT;
        for name in path.names() {
            // One inode decode per directory: the ACL authorizes the traversal (whether
            // or not the directory blob is buffered) and, with the MAC, verifies an
            // engine-read directory blob just below.
            let (acl, mac, _sig) = read_meta(&inodes, &self.table, akey)?;
            perm::access::authorize(&self.principal, akey, acl.as_ref(), Rights::Access)?;

            // A directory buffered by this transaction's own writes is authoritative
            // and trusted: read the child from it, past the engine and its integrity
            // check (a buffered blob is sealed only at the commit-time flush).
            if self.dirs.dirty()
                && let Some(found) = self
                    .dirs
                    .read(|dirs| dirs.get(&akey).map(|children| children.get(name.as_str()).copied()))
            {
                match found {
                    Some(child) => akey = child,
                    None => return Ok(None),
                }

                continue;
            }

            let Some(entry) = read_entry(data, akey)? else {
                return Ok(None);
            };

            // A tampered directory blob could redirect a name to another a-node, so
            // verify each directory descended through.
            self.check_mac(akey, &entry, acl.as_ref(), mac)?;

            let (kind, payload) = entry_split(&entry)?;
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

    /// Loads the current (uncommitted) value of the file at `path`, or `None` if
    /// absent. Errors if `path` names a directory.
    pub(crate) fn load_value_at(&self, path: &APath) -> AdbResult<Option<Value>> {
        let table = self.txn.open_table(data_def(&self.table))?;

        // Buffer-aware resolve, so a file under a directory created earlier in this
        // transaction is found. No access checks — this is the writer's own read; the
        // enforced walk runs on the write itself.
        let Some(akey) = self.resolve_buffered(&table, path)? else {
            return Ok(None);
        };

        // A file edited earlier in this transaction lives in the buffer — trusted, and
        // sealed only at commit; otherwise read and verify the engine entry.
        let entry = if let Some(buffered) = self.dirs.file_get(akey) {
            buffered
        } else {
            let Some(entry) = read_entry(&table, akey)? else {
                return Ok(None);
            };

            #[cfg(feature = "permissions")]
            self.verify_entry(akey, &entry)?;

            entry
        };

        let (kind, payload) = entry_split(&entry)?;
        match kind {
            EntryKind::File => Ok(Some(decode(payload)?)),
            EntryKind::Dir => Err(AdbError::CannotAccess(format!("'{path}' is a directory, not a file"))),
        }
    }

    /// Creates the directory at `path` (and any missing ancestors). Idempotent;
    /// errors if a path component is an existing file.
    pub fn mkdir(&self, path: impl IntoArborPath) -> AdbResult<()> {
        let path = path.into_arbor_path()?;
        let mut data = self.txn.open_table(data_def(&self.table))?;

        #[cfg(feature = "entry-timestamps")]
        let mut inodes = self.txn.open_table(INODES_TABLE)?;

        #[cfg(feature = "permissions")]
        let mut ctx = Context::new(&mut data, &mut inodes, &self.table, self.principal.as_ref(), &self.dirs);
        #[cfg(all(feature = "entry-timestamps", not(feature = "permissions")))]
        let mut ctx = Context::new(&mut data, &mut inodes, &self.table, &self.dirs);
        #[cfg(not(feature = "entry-timestamps"))]
        let mut ctx = Context::new(&mut data, &self.dirs);

        table::ensure_dir(&mut ctx, &path)?;

        Ok(())
    }

    /// Changes the owner of the file or directory at `path` to the user named
    /// `owner`. Only the master user, a master-group member, or the current owner
    /// may do this (write access alone is not enough).
    #[cfg(feature = "permissions")]
    pub fn chown(&self, path: impl IntoArborPath, owner: &str) -> AdbResult<()> {
        let path = path.into_arbor_path()?;

        let new_uid = {
            let meta = self.txn.open_table(META_TABLE)?;
            perm::store::uid_of(&meta, owner)?
        }
        .ok_or_else(|| AdbError::CannotAccess(format!("no user named '{owner}'")))?;

        let mut data = self.txn.open_table(data_def(&self.table))?;
        let mut inodes = self.txn.open_table(INODES_TABLE)?;
        let mut ctx = Context::new(&mut data, &mut inodes, &self.table, self.principal.as_ref(), &self.dirs);

        table::chown_into(&mut ctx, &path, new_uid)
    }

    /// Resolves a group name to its id, erroring if no such group exists.
    #[cfg(feature = "permissions")]
    fn require_gid(&self, group: &str) -> AdbResult<u32> {
        let meta = self.txn.open_table(META_TABLE)?;

        perm::store::gid_of(&meta, group)?.ok_or_else(|| AdbError::CannotAccess(format!("no group named '{group}'")))
    }

    /// Grants `rights` to `class` on the file or directory at `path`. For a
    /// [`Group`](AclClass::Group) this inserts or updates that group's entry — adding
    /// the a-node to the group if needed — and setting a group to [`Rights::None`]
    /// removes it. Requires `Modify` on the a-node; the root's ACL cannot be changed.
    #[cfg(feature = "permissions")]
    pub fn set_acl(&self, path: impl IntoArborPath, class: AclClass, rights: Rights) -> AdbResult<()> {
        let path = path.into_arbor_path()?;

        // Resolve a group name to its id before opening the write context.
        let gid = match &class {
            AclClass::Group(name) => Some(self.require_gid(name)?),
            _ => None,
        };

        let mut data = self.txn.open_table(data_def(&self.table))?;
        let mut inodes = self.txn.open_table(INODES_TABLE)?;
        let mut ctx = Context::new(&mut data, &mut inodes, &self.table, self.principal.as_ref(), &self.dirs);

        table::set_acl_into(&mut ctx, &path, |acl| match class {
            AclClass::User => acl.set_owner_rights(rights),
            AclClass::Other => acl.set_other_rights(rights),
            AclClass::Group(_) => acl.set_group_rights(gid.expect("a group class resolves a gid"), rights),
        })
    }

    /// Adds the file or directory at `path` to `group`, granting that group
    /// [`Access`](Rights::Access) unless it already has an entry (whose grade is
    /// then kept). Use [`set_acl`](Self::set_acl) to grant a stronger grade.
    /// Requires `Modify` on the a-node.
    #[cfg(feature = "permissions")]
    pub fn add_group(&self, path: impl IntoArborPath, group: &str) -> AdbResult<()> {
        let path = path.into_arbor_path()?;
        let gid = self.require_gid(group)?;

        let mut data = self.txn.open_table(data_def(&self.table))?;
        let mut inodes = self.txn.open_table(INODES_TABLE)?;
        let mut ctx = Context::new(&mut data, &mut inodes, &self.table, self.principal.as_ref(), &self.dirs);

        table::set_acl_into(&mut ctx, &path, |acl| acl.add_group(gid))
    }

    /// Removes the file or directory at `path` from `group` (a no-op if it is not a
    /// member). Requires `Modify` on the a-node.
    #[cfg(feature = "permissions")]
    pub fn del_group(&self, path: impl IntoArborPath, group: &str) -> AdbResult<()> {
        let path = path.into_arbor_path()?;
        let gid = self.require_gid(group)?;

        let mut data = self.txn.open_table(data_def(&self.table))?;
        let mut inodes = self.txn.open_table(INODES_TABLE)?;
        let mut ctx = Context::new(&mut data, &mut inodes, &self.table, self.principal.as_ref(), &self.dirs);

        table::set_acl_into(&mut ctx, &path, |acl| acl.remove_group(gid))
    }

    /// Removes the file or directory at `path` (a directory with its whole
    /// subtree). Returns whether anything was removed.
    pub fn rm(&self, path: impl IntoArborPath) -> AdbResult<bool> {
        let path = path.into_arbor_path()?;
        if path.is_root() {
            return Err(AdbError::CannotAccess(String::from("cannot remove the root")));
        }

        self.reindex_around(std::slice::from_ref(&path), |ctx| table::rm_into(ctx, &path))
    }

    /// Moves the a-node at `src` to `dst`, keeping its identity (a relink, not a
    /// copy — so `mv` is O(1) and any accessor holding the a-node's `AKey` stays
    /// valid). Creates `dst`'s parent directories and replaces an existing `dst`.
    /// Errors if `dst` is `src` itself or a descendant of it.
    pub fn mv(&self, src: impl IntoArborPath, dst: impl IntoArborPath) -> AdbResult<()> {
        let src = src.into_arbor_path()?;
        let dst = dst.into_arbor_path()?;

        if dst.names().starts_with(src.names()) {
            return Err(AdbError::CannotAccess(String::from(
                "cannot move an a-node onto itself or into a descendant",
            )));
        }

        if src.is_root() {
            return Err(AdbError::CannotAccess(String::from("cannot move the root")));
        }
        if dst.is_root() {
            return Err(AdbError::CannotAccess(String::from("cannot move onto the root")));
        }

        // The entity leaves `src` and appears at `dst`, so both scopes are re-indexed.
        let scopes = [src.clone(), dst.clone()];

        self.reindex_around(&scopes, |ctx| table::mv_into(ctx, &src, &dst))
    }

    /// Copies the subtree at `src` to `dst` under fresh identities (a deep copy).
    /// Creates `dst`'s parent directories and replaces an existing `dst`. Errors
    /// if `dst` is `src` itself or a descendant of it.
    pub fn cp(&self, src: impl IntoArborPath, dst: impl IntoArborPath) -> AdbResult<()> {
        let src = src.into_arbor_path()?;
        let dst = dst.into_arbor_path()?;

        if dst.names().starts_with(src.names()) {
            return Err(AdbError::CannotAccess(String::from(
                "cannot copy an a-node onto itself or into a descendant",
            )));
        }

        if dst.is_root() {
            return Err(AdbError::CannotAccess(String::from("cannot copy onto the root")));
        }

        // A copy creates fresh entities at `dst`; `src` is unchanged, so only `dst`
        // needs re-indexing.
        self.reindex_around(std::slice::from_ref(&dst), |ctx| table::cp_into(ctx, &src, &dst))
    }

    /// Loads the table's registered indexes (empty when it has none).
    fn indexes(&self) -> AdbResult<Vec<IndexEntry>> {
        let meta = self.txn.open_table(META_TABLE)?;

        registry::for_table(&meta, &self.table)
    }

    /// Brackets a mutation with index maintenance: remove the affected entities'
    /// current index entries, apply the mutation, then insert the entries the new
    /// state implies. An unindexed table takes the zero-overhead path.
    fn reindex_around<T>(
        &self,
        scopes: &[APath],
        apply: impl FnOnce(&mut Context<'_, '_>) -> AdbResult<T>,
    ) -> AdbResult<T> {
        // An index-free database (the common case) skips the registry read entirely —
        // no `$metadata` open, no registry decode — on every mutation.
        let indexes = if self.inner.has_any_index() {
            self.indexes()?
        } else {
            Vec::new()
        };

        let mut data = self.txn.open_table(data_def(&self.table))?;

        #[cfg(feature = "entry-timestamps")]
        let mut inodes = self.txn.open_table(INODES_TABLE)?;

        if indexes.is_empty() {
            #[cfg(feature = "permissions")]
            let mut ctx = Context::new(&mut data, &mut inodes, &self.table, self.principal.as_ref(), &self.dirs);
            #[cfg(all(feature = "entry-timestamps", not(feature = "permissions")))]
            let mut ctx = Context::new(&mut data, &mut inodes, &self.table, &self.dirs);
            #[cfg(not(feature = "entry-timestamps"))]
            let mut ctx = Context::new(&mut data, &self.dirs);

            return apply(&mut ctx);
        }

        // Index maintenance below reads the engine directly, so the engine must
        // reflect the current directory structure: flush any buffered directories
        // (from earlier writes in this transaction) and stop buffering for the rest
        // of it. A no-op when buffering is already off (the usual indexed case).
        {
            let (dirs, files) = self.dirs.take_and_disable();
            if !dirs.is_empty() || !files.is_empty() {
                #[cfg(feature = "permissions")]
                let mut ctx = Context::new(&mut data, &mut inodes, &self.table, self.principal.as_ref(), &self.dirs);
                #[cfg(all(feature = "entry-timestamps", not(feature = "permissions")))]
                let mut ctx = Context::new(&mut data, &mut inodes, &self.table, &self.dirs);
                #[cfg(not(feature = "entry-timestamps"))]
                let mut ctx = Context::new(&mut data, &self.dirs);

                table::flush_buffered(&mut ctx, dirs, files)?;
            }
        }

        let mut index = self.txn.open_table(INDEX_TABLE)?;

        for scope in scopes {
            maintenance::delete(&data, &mut index, &indexes, scope)?;
        }

        // Build the write context only around the mutation itself, so index
        // maintenance keeps its shared borrow of the data table before and after.
        let result = {
            #[cfg(feature = "permissions")]
            let mut ctx = Context::new(&mut data, &mut inodes, &self.table, self.principal.as_ref(), &self.dirs);
            #[cfg(all(feature = "entry-timestamps", not(feature = "permissions")))]
            let mut ctx = Context::new(&mut data, &mut inodes, &self.table, &self.dirs);
            #[cfg(not(feature = "entry-timestamps"))]
            let mut ctx = Context::new(&mut data, &self.dirs);

            apply(&mut ctx)?
        };

        for scope in scopes {
            if maintenance::insert(&data, &mut index, &indexes, scope)? {
                self.keeps_null_distinct.store(true, Ordering::Relaxed);
            }
        }

        Ok(result)
    }

    /// A view of this transaction whose access paths are relative to `root`.
    pub fn rooted(&self, root: impl IntoArborPath) -> AdbResult<RootedWrite<'_>> {
        Ok(RootedWrite::new(self, root.into_arbor_path()?))
    }

    // -- Reads over this transaction's own (uncommitted) state ---------------
    //
    // A writer reads exactly what a reader does, but over its own pending
    // changes and without the caches — so a read-modify-write stays atomic
    // within one transaction. See the [`ReadOps`] surface for the shared bodies.

    /// Loads a typed value from the file at `path`, or `None` if absent. Errors if
    /// `path` names a directory.
    pub fn load<T: AData>(&self, path: impl IntoArborPath) -> AdbResult<Option<T>> {
        grab::load(self, path)
    }

    /// Loads a file stored at `path` into any [`serde::de::DeserializeOwned`] value,
    /// reading the value blob directly over the zero-copy codec. `None` if absent;
    /// errors if `path` names a directory.
    #[cfg(feature = "serde")]
    pub fn load_serde_value<T: serde::de::DeserializeOwned>(&self, path: impl IntoArborPath) -> AdbResult<Option<T>> {
        grab::load_serde_value(self, path)
    }

    /// Loads the whole dynamic [`Value`] stored in the file at `path`, or `None` if
    /// there is nothing there. Errors if `path` names a directory.
    pub fn load_value(&self, path: impl IntoArborPath) -> AdbResult<Option<Value>> {
        grab::load_value(self, path)
    }

    /// Opens a read accessor over the file at `path`, navigating its value blob
    /// zero-copy. `None` if the file is absent; errors if `path` names a directory.
    /// The accessor owns a snapshot of the blob, so it may outlive the transaction.
    /// For a *mutable* accessor use [`fetch_mut`](Self::fetch_mut).
    pub fn fetch<A: ARef<'static>>(&self, path: impl IntoArborPath) -> AdbResult<Option<A>> {
        grab::fetch(self, path)
    }

    /// Reads the scalar at `at` inside the file at `path`, navigating the value
    /// blob zero-copy. `None` if the file or the inner path is absent, or if the
    /// inner path does not land on a scalar leaf.
    pub fn get(&self, path: impl IntoArborPath, at: impl IntoValuePath) -> AdbResult<Option<Scalar>> {
        grab::get(self, path, at)
    }

    /// Reads a typed scalar at `at` inside the file at `path`.
    pub fn get_as<V: AValue>(&self, path: impl IntoArborPath, at: impl IntoValuePath) -> AdbResult<Option<V>> {
        grab::get_as(self, path, at)
    }

    /// The filesystem kind (file or directory) at `path`, or `None` if absent.
    pub fn kind(&self, path: impl IntoArborPath) -> AdbResult<Option<EntryKind>> {
        grab::kind(self, path)
    }

    /// Whether a file or directory exists at `path`.
    pub fn exists(&self, path: impl IntoArborPath) -> AdbResult<bool> {
        grab::exists(self, path)
    }

    /// Lists the direct children of the directory at `path`, as `(name, kind)`
    /// pairs in name order. Errors if `path` names a file.
    pub fn ls(&self, path: impl IntoArborPath) -> AdbResult<Vec<Entry>> {
        grab::ls(self, path)
    }

    /// The created / modified / accessed timestamps of the a-node at `path`, or
    /// `None` if the a-node is absent or has no recorded metadata yet.
    #[cfg(feature = "entry-timestamps")]
    pub fn times(&self, path: impl IntoArborPath) -> AdbResult<Option<NodeTimestamps>> {
        grab::times(self, path)
    }

    /// The [`Rights`] the file or directory at `path` grants `class`. Errors with
    /// [`ValueNotFound`](AdbError::ValueNotFound) if nothing exists at `path`.
    #[cfg(feature = "permissions")]
    pub fn get_acl(&self, path: impl IntoArborPath, class: AclClass) -> AdbResult<Rights> {
        grab::get_acl(self, path, class)
    }

    /// The name of the owner of the file or directory at `path`, or `None` if the
    /// a-node is absent or has no ACL.
    #[cfg(feature = "permissions")]
    pub fn owner(&self, path: impl IntoArborPath) -> AdbResult<Option<String>> {
        grab::owner(self, path)
    }

    /// The names of the groups the file or directory at `path` belongs to, sorted.
    #[cfg(feature = "permissions")]
    pub fn groups(&self, path: impl IntoArborPath) -> AdbResult<Vec<String>> {
        grab::groups(self, path)
    }

    /// Finds the entities an index points at, recomposing each as a `T`. Sees this
    /// transaction's own uncommitted changes.
    pub fn find<T: AData>(&self, index: &str, values: &[Scalar]) -> AdbResult<Vec<T>> {
        grab::find(self, index, values)
    }

    /// Starts an [`IndexQuery`] against `index` — a builder for prefix matches,
    /// reverse order, and subtree scoping. Sees this transaction's own uncommitted
    /// changes.
    pub fn query(&self, index: &str) -> IndexQuery<'_> {
        IndexQuery::new(self, index)
    }

    /// Commits the transaction, making its changes durable and advancing the
    /// database generation (so cached resolutions from earlier snapshots retire).
    pub fn commit(self) -> AdbResult<()> {
        let WriteTxn {
            mut txn,
            table,
            inner,
            dirs,
            durability,
            keeps_null_distinct,
            #[cfg(feature = "permissions")]
            principal,
        } = self;

        // Flush the write-back cache: every directory mutated in this transaction is
        // encoded, written, and — under `permissions` — sealed once here, rather than
        // on each child link.
        {
            let (buffered_dirs, buffered_files) = dirs.take();
            if !buffered_dirs.is_empty() || !buffered_files.is_empty() {
                let mut data = txn.open_table(data_def(&table))?;

                #[cfg(feature = "entry-timestamps")]
                let mut inodes = txn.open_table(INODES_TABLE)?;

                #[cfg(feature = "permissions")]
                let mut ctx = Context::new(&mut data, &mut inodes, &table, principal.as_ref(), &dirs);
                #[cfg(all(feature = "entry-timestamps", not(feature = "permissions")))]
                let mut ctx = Context::new(&mut data, &mut inodes, &table, &dirs);
                #[cfg(not(feature = "entry-timestamps"))]
                let mut ctx = Context::new(&mut data, &dirs);

                table::flush_buffered(&mut ctx, buffered_dirs, buffered_files)?;
            }
        }

        // Persist any buffered read access times in this same transaction.
        #[cfg(feature = "entry-timestamps")]
        {
            let batch = inner.drain_access_log();
            if !batch.is_empty() {
                let mut inodes = txn.open_table(INODES_TABLE)?;
                for ((table, akey), when) in batch {
                    inode::bump_access(&mut inodes, &table, akey, when)?;
                }
            }
        }

        // A transaction that kept a `Null` distinct in a unique index records, with
        // those entries, that a reader must understand them (once per database).
        let recorded = keeps_null_distinct.into_inner() && requirement::require_unique_nulls_distinct(&txn, &inner)?;

        // Apply this transaction's durability to the engine commit (the default is
        // full/`Immediate`; a relaxed level trades recent-commit crash-safety for speed).
        txn.set_durability(durability.to_engine())?;

        let guard = inner
            .version_lock()
            .write()
            .map_err(|_| AdbError::CannotAccess(String::from("the version lock was poisoned")))?;

        txn.commit()?;
        inner.bump_generation();
        drop(guard);

        if recorded {
            inner.mark_requires_unique_nulls_distinct();
        }

        Ok(())
    }
}

impl Grab for WriteTxn {
    fn resolve(&self, path: &APath) -> AdbResult<Option<AKey>> {
        let data = self.txn.open_table(data_def(&self.table))?;

        // Under `permissions`, an enforced handle walks with a per-directory ACL check.
        #[cfg(feature = "permissions")]
        if self.enforced() {
            return self.resolve_enforced(&data, path);
        }

        // A reader on this transaction must see directories buffered by its own
        // uncommitted writes, so the walk consults the write-back cache per segment.
        self.resolve_buffered(&data, path)
    }

    fn entry_blob(&self, akey: AKey) -> AdbResult<Option<Arc<Vec<u8>>>> {
        // A directory buffered in this transaction has no committed blob yet; encode
        // its cached child-map so a read (a `kind`/`ls` probe) sees the current state.
        if self.dirs.dirty()
            && let Some(blob) = self
                .dirs
                .read(|dirs| dirs.get(&akey).map(|children| dir_entry(&encode_dir(children))))
        {
            return Ok(Some(Arc::new(blob)));
        }

        // A file edited in this transaction lives in the buffer (trusted, sealed only
        // at commit), so a read over this transaction's own state sees the edit.
        if let Some(entry) = self.dirs.file_get(akey) {
            return Ok(Some(Arc::new(entry)));
        }

        let data = self.txn.open_table(data_def(&self.table))?;

        Ok(read_entry(&data, akey)?.map(Arc::new))
    }

    fn lookup_index(&self, index: &str) -> AdbResult<Option<IndexEntry>> {
        let meta = self.txn.open_table(META_TABLE)?;

        registry::lookup(&meta, &self.table, index)
    }

    fn scan_index(&self, entry: &IndexEntry, cols: &[u8]) -> AdbResult<Vec<AKey>> {
        let index_table = self.txn.open_table(INDEX_TABLE)?;

        scan::scan_prefix(&index_table, entry.id(), cols, entry.def().unique())
    }

    fn affected_under(&self, pattern: &Pattern, root: &APath) -> AdbResult<Vec<AKey>> {
        let data = self.txn.open_table(data_def(&self.table))?;

        pattern.affected_entities(&data, root)
    }

    #[cfg(feature = "permissions")]
    fn authorize(&self, akey: AKey, needed: Rights) -> AdbResult<()> {
        if !self.enforced() {
            return Ok(());
        }

        let inodes = self.txn.open_table(INODES_TABLE)?;
        let acl = read_acl(&inodes, &self.table, akey)?;

        perm::access::authorize(&self.principal, akey, acl.as_ref(), needed)
    }

    #[cfg(feature = "permissions")]
    fn verify(&self, akey: AKey, blob: &[u8]) -> AdbResult<()> {
        // An entry buffered by this transaction's own writes is trusted state whose
        // integrity tags are sealed only at the commit-time flush, so do not verify it
        // (a read of it here — an `ls`/`kind`/value probe — sees the buffered blob).
        if self.dirs.dirty() && self.dirs.read(|dirs| dirs.contains_key(&akey)) {
            return Ok(());
        }
        if self.dirs.file_contains(akey) {
            return Ok(());
        }

        self.verify_entry(akey, blob)
    }

    #[cfg(feature = "permissions")]
    fn acl_of(&self, akey: AKey) -> AdbResult<Option<Acl>> {
        let inodes = self.txn.open_table(INODES_TABLE)?;

        read_acl(&inodes, &self.table, akey)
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
    fn record_access(&self, akey: AKey) {
        // A writer deposits directly into the database-wide log; `commit` persists
        // it in this same transaction.
        self.inner.deposit_access(&self.table, vec![(akey, timestamp_now())]);
    }

    #[cfg(feature = "entry-timestamps")]
    fn timestamps_of(&self, akey: AKey) -> AdbResult<Option<NodeTimestamps>> {
        let inodes = self.txn.open_table(INODES_TABLE)?;

        read_timestamps(&inodes, &self.table, akey)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        codec::encode,
        engine::file_entry,
        index::{registry, IndexColumn, IndexDef},
        data::Scalar,
        ArborDb,
    };

    use redb::ReadableTable; // `index.iter()` in the assertions below
    use std::collections::BTreeMap;

    fn user(age: i64) -> Value {
        Value::Node(BTreeMap::from([(String::from("age"), Value::Leaf(Scalar::I64(age)))]))
    }

    /// The number of physical entries in the shared index table.
    fn index_entries(w: &WriteTxn) -> usize {
        let index = w.txn.open_table(INDEX_TABLE).unwrap();

        index.iter().unwrap().count()
    }

    #[test]
    fn store_and_rm_maintain_a_registered_index() {
        let db = ArborDb::create_in_memory().unwrap();
        let table = db.open_table("t").unwrap();
        let w = table.write().unwrap();

        // Register a `users/*` index on the `age` column (raw, via the txn — the
        // public `create_index` lands in a later sub-phase).
        {
            let mut meta = w.txn.open_table(META_TABLE).unwrap();
            let def = IndexDef::new(
                String::from("by_age"),
                String::from("users/*"),
                vec![IndexColumn::asc(VPath::root().child_name("age"))],
                false,
            );

            registry::create(&mut meta, "t", &def).unwrap();
        }

        // Creating the index the raw way skips `Table::create_index`, which is what
        // primes the write path's fast-path flag; set it by hand so the stores below
        // take the index-maintaining path, as they would through the public API.
        w.inner.mark_has_index();

        // Each store under the pattern adds one entry.
        w.store_value("users/alice", &user(30)).unwrap();
        w.store_value("users/bob", &user(40)).unwrap();
        assert_eq!(index_entries(&w), 2);

        // Editing a column rewrites the entity's entry — still one per entity.
        w.store_value("users/alice", &user(31)).unwrap();
        assert_eq!(index_entries(&w), 2);

        // A store outside the pattern is not indexed.
        w.store_value("orgs/acme", &user(99)).unwrap();
        assert_eq!(index_entries(&w), 2);

        // Removing an entity drops its entry.
        w.rm("users/bob").unwrap();
        assert_eq!(index_entries(&w), 1);

        w.commit().unwrap();
    }

    #[test]
    fn patch_scalar_replaces_a_same_width_leaf_in_place() {
        let mut entry = file_entry(&encode(&user(30)));
        let len_before = entry.len();
        let age = VPath::root().child_name("age");

        // I64 → I64 keeps the width, so the blob is patched without changing length.
        assert!(table::patch_scalar(&mut entry, &age, &Scalar::I64(31)).unwrap());
        assert_eq!(entry.len(), len_before);

        let (kind, payload) = entry_split(&entry).unwrap();
        assert_eq!(kind, EntryKind::File);
        assert_eq!(decode(payload).unwrap(), user(31));
    }

    #[test]
    fn patch_scalar_declines_a_width_change_or_non_leaf() {
        let mut entry = file_entry(&encode(&user(30)));

        // A width change (I64 → Str), a non-leaf path (the object root), and an absent
        // field all decline, leaving the caller to re-encode.
        let age = VPath::root().child_name("age");
        assert!(!table::patch_scalar(&mut entry, &age, &Scalar::Str(String::from("thirty"))).unwrap());
        assert!(!table::patch_scalar(&mut entry, &VPath::root(), &Scalar::I64(1)).unwrap());

        let missing = VPath::root().child_name("missing");
        assert!(!table::patch_scalar(&mut entry, &missing, &Scalar::I64(1)).unwrap());

        // A declined patch leaves the entry byte-for-byte unchanged.
        let (_, payload) = entry_split(&entry).unwrap();
        assert_eq!(decode(payload).unwrap(), user(30));
    }

    #[test]
    fn an_in_place_scalar_edit_maintains_a_registered_index() {
        let db = ArborDb::create_in_memory().unwrap();
        let table = db.open_table("t").unwrap();

        {
            let w = table.write().unwrap();

            {
                let mut meta = w.txn.open_table(META_TABLE).unwrap();
                let def = IndexDef::new(
                    String::from("by_age"),
                    String::from("users/*"),
                    vec![IndexColumn::asc(VPath::root().child_name("age"))],
                    false,
                );

                registry::create(&mut meta, "t", &def).unwrap();
            }

            // See `store_and_rm_maintain_a_registered_index`: the raw registry write
            // skips the flag `Table::create_index` normally sets, so prime it by hand.
            w.inner.mark_has_index();

            w.store_value("users/alice", &user(30)).unwrap();
            assert_eq!(index_entries(&w), 1);

            // An in-place edit of the indexed column keeps exactly one entry: the old
            // key is removed and the new one inserted around the patch.
            let age = VPath::root().child_name("age");
            w.put_scalar_at(&APath::parse("users/alice").unwrap(), None, &age, Scalar::I64(31))
                .unwrap();
            assert_eq!(index_entries(&w), 1);

            w.commit().unwrap();
        }

        // The edit persisted.
        let r = table.read().unwrap();
        assert_eq!(r.get_as::<i64>("users/alice", "age").unwrap(), Some(31));
    }

    #[test]
    fn a_correct_scalar_hint_patches_the_hinted_a_node() {
        let db = ArborDb::create_in_memory().unwrap();
        let table = db.open_table("t").unwrap();
        let alice = APath::parse("users/alice").unwrap();
        let age = VPath::root().child_name("age");

        {
            let w = table.write().unwrap();
            w.store_value("users/alice", &user(30)).unwrap();

            // The key the file actually resolves to — the hint a mutable accessor
            // would carry. Resolved through the transaction's own (cache-aware) surface
            // so it sees the just-stored file whose parent directory is still buffered.
            let akey = Grab::resolve(&w, &alice).unwrap().unwrap();
            let epoch = w.structure_epoch();

            w.put_scalar_at(&alice, Some((akey, epoch)), &age, Scalar::I64(31))
                .unwrap();
            w.commit().unwrap();
        }

        let r = table.read().unwrap();
        assert_eq!(r.get_as::<i64>("users/alice", "age").unwrap(), Some(31));
    }

    #[test]
    fn a_stale_scalar_hint_falls_back_to_resolving_the_path() {
        let db = ArborDb::create_in_memory().unwrap();
        let table = db.open_table("t").unwrap();
        let alice = APath::parse("users/alice").unwrap();
        let age = VPath::root().child_name("age");

        {
            let w = table.write().unwrap();
            w.store_value("users/alice", &user(30)).unwrap();

            // A hint that names no live a-node (as a cursor's key would after the path
            // was removed) is not trusted: the write resolves the path afresh and still
            // lands on the real file, exactly as the un-hinted path does.
            let stale = AKey::generate();
            w.put_scalar_at(&alice, Some((stale, w.structure_epoch())), &age, Scalar::I64(31))
                .unwrap();
            w.commit().unwrap();
        }

        let r = table.read().unwrap();
        assert_eq!(r.get_as::<i64>("users/alice", "age").unwrap(), Some(31));
    }

    #[test]
    fn a_relinked_target_invalidates_the_scalar_hint() {
        let db = ArborDb::create_in_memory().unwrap();
        let table = db.open_table("t").unwrap();
        let src = APath::parse("a/b").unwrap();
        let root = VPath::root();

        {
            let w = table.write().unwrap();
            // A leaf file, the shape a `LeafMut` cursor edits (its scalar patch targets
            // the root `VPath`).
            w.store::<i64>("a/b", &30).unwrap();

            // The hint a mutable cursor would carry: the file's key and the
            // structural-change count at the moment it was resolved.
            let akey = Grab::resolve(&w, &src).unwrap().unwrap();
            let epoch = w.structure_epoch();

            // `mv` relinks that key to `c/d`; since an `AKey` is stable across renames
            // the hinted key is still live, but `a/b` no longer resolves to it. The
            // bumped structural-change count invalidates the hint, so the write
            // re-resolves `a/b` afresh — recreating the file there — instead of silently
            // patching the moved `c/d` entry the hint still names.
            w.mv("a/b", "c/d").unwrap();
            w.put_scalar_at(&src, Some((akey, epoch)), &root, Scalar::I64(99))
                .unwrap();

            w.commit().unwrap();
        }

        let r = table.read().unwrap();
        // The moved original is untouched...
        assert_eq!(r.load::<i64>("c/d").unwrap(), Some(30));
        // ...and `a/b` was recreated with the new scalar.
        assert_eq!(r.load::<i64>("a/b").unwrap(), Some(99));
    }

    #[test]
    fn durability_levels_commit_visibly() {
        // Both levels commit successfully and are visible to later reads in the same
        // process; the level governs only crash-survival, never in-process visibility.
        for durability in [Durability::None, Durability::Immediate] {
            let db = ArborDb::create_in_memory().unwrap();
            let table = db.open_table("t").unwrap();

            let w = table.write().unwrap().with_durability(durability);
            w.store_value("users/alice", &user(30)).unwrap();
            w.commit().unwrap();

            let r = table.read().unwrap();
            assert_eq!(r.get_as::<i64>("users/alice", "age").unwrap(), Some(30));
        }
    }

    #[test]
    fn none_durability_commits_on_a_file_backend() {
        // The relaxed level applies on a real file backend (not just in-memory): the
        // commit succeeds and its write is readable back on the same handle.
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("t.adb");

        let db = ArborDb::create(&path).unwrap();
        let table = db.open_table("t").unwrap();

        let w = table.write().unwrap().with_durability(Durability::None);
        w.store_value("k", &user(7)).unwrap();
        w.commit().unwrap();

        let r = table.read().unwrap();
        assert_eq!(r.get_as::<i64>("k", "age").unwrap(), Some(7));
    }
}
