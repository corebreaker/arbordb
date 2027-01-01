//! The state a write transaction reads: its own uncommitted tables and write-back cache, opened for one read.
//!
//! [`OwnState`] lends the reads of a [`WriteTxn`] the [`Grab`] primitives they run on:
//! the path walk, with or without access checks, the entries and their kinds,
//! and, under `permissions`, the writer's access and integrity checks,
//! each remembered for the rest of the transaction in its `CheckMemo`.

use std::collections::{HashMap, HashSet};

#[cfg(feature = "permissions")]
use std::cell::RefCell;

#[cfg(feature = "entry-timestamps")]
use std::cell::OnceCell;

use redb::{ReadableTable, Table};
use smol_str::SmolStr;

use super::{context::Directory, grab::Grab, WriteTxn};

use crate::{
    codec::Depth,
    engine::{
        child_of,
        directories_of,
        fetch_entry_kind,
        get_entry_kind,
        held_by_entry,
        name_in_entry,
        read_head,
        with_entry,
        Directories,
        EngineResult,
        EntryBlob,
        EntryBytes,
        EntryKind,
        Format,
        Head,
        INDEX_TABLE,
        META_TABLE,
    },
    error::AdbResult,
    index::{
        registry::{self, IndexEntry},
        scan::{self, RowVisitor},
        Names,
        Pattern,
        Span,
    },
    path::APath,
    AKey,
};

#[cfg(feature = "entry-timestamps")]
use crate::inode::{read_timestamps, InodeTable, NodeTimestamps, INODES_TABLE};

#[cfg(feature = "permissions")]
use crate::{
    acl::Rights,
    codec::ArchivedDir,
    engine::entry_split,
    error::AdbError,
    inode::{read_acl, read_meta, Acl},
    perm::{self, Principal},
};

/// One read over a write transaction's own uncommitted state:
/// the [`Grab`] primitives every read through a [`WriteTxn`] runs on.
///
/// It opens the transaction's data table once, for the span of the read:
/// the path walk and every entry the read fetches share that handle, borrowing the engine's pages in place.
/// A directory or a file this transaction buffered is read from its write-back cache instead,
/// authoritative until the commit-time flush. The `$inodes` table is opened on the first inode the read needs,
/// and shared by the rest of it the same way: a read whose checks the transaction has all passed already opens none.
/// The engine lets a write transaction hold one handle per table at a time, and every mutation opens its own,
/// so an `OwnState` lives for one read only and never across a mutation.
///
/// Since no write runs during the read, an inode it decodes stays current until it ends:
/// a file authorized and then verified by the same read has its inode decoded once, for both its ACL and its MAC.
pub(crate) struct OwnState<'w> {
    /// The transaction read.
    writer:  &'w WriteTxn,
    /// The data table, open for the span of the read.
    data:    Table<'w, u128, EntryBytes>,
    /// The `$inodes` table, opened on the first inode the read needs and held for the rest of it.
    #[cfg(feature = "entry-timestamps")]
    inodes:  OnceCell<InodeTable<'w>>,
    /// The ACL and MAC of the a-node [`authorize`](Grab::authorize) last decoded,
    /// kept for the [`verify`](Grab::verify) that follows it, when that a-node still has to be verified.
    /// A single slot, since every read verifies an a-node right after authorizing it:
    /// each authorization empties it first, and a verification that finds another a-node's inode in it
    /// fails a debug assertion, so that a read interleaving two a-nodes' checks cannot lose the decode unnoticed.
    #[cfg(feature = "permissions")]
    pending: RefCell<Option<PendingMeta>>,
}

/// An a-node's key, with the ACL and MAC an authorization decoded from its inode for the verification to come.
#[cfg(feature = "permissions")]
type PendingMeta = (AKey, Option<Acl>, Option<[u8; 32]>);

impl<'w> OwnState<'w> {
    /// Opens `writer`'s data table for one read.
    pub(super) fn open(writer: &'w WriteTxn) -> AdbResult<Self> {
        Ok(Self {
            data: writer.target().open(writer.txn())?,
            writer,
            #[cfg(feature = "entry-timestamps")]
            inodes: OnceCell::new(),
            #[cfg(feature = "permissions")]
            pending: RefCell::new(None),
        })
    }

    /// The `$inodes` table, opened on the first call and shared by every later one of this read.
    #[cfg(feature = "entry-timestamps")]
    fn inodes(&self) -> AdbResult<&InodeTable<'w>> {
        if let Some(inodes) = self.inodes.get() {
            return Ok(inodes);
        }

        let opened = self.writer.txn().open_table(INODES_TABLE).engine()?;

        Ok(self.inodes.get_or_init(|| opened))
    }

    /// Walks `path` down the directory tree with no access checks (see `walk_enforced`).
    /// A directory this transaction buffered is read from its write-back cache, which the engine trails until commit;
    /// any other is read in place, out of the engine's page.
    pub(super) fn walk(&self, path: &APath) -> AdbResult<Option<AKey>> {
        let dirs = self.writer.dirs();

        let mut akey = AKey::ROOT;
        for name in path.names() {
            // A buffered parent is authoritative; otherwise walk the engine.
            let next = if dirs.dirty()
                && let Some(found) =
                    dirs.read(|buffered| buffered.get(&akey).map(|dir| dir.children.get(name.as_str()).copied()))
            {
                found
            } else {
                child_of(&self.data, akey, name.as_str())?
            };

            match next {
                Some(child) => akey = child,
                None => return Ok(None),
            }
        }

        Ok(Some(akey))
    }

    /// Walks `path` down the directory tree with an `Access` check (and integrity verify) on every directory traversed.
    /// `None` if a component along the way is missing.
    ///
    /// Both checks are remembered for the rest of the transaction: a directory it has already checked is walked
    /// through without reading its inode, nor hashing its blob, however many children it holds.
    #[cfg(feature = "permissions")]
    fn walk_enforced(&self, path: &APath) -> AdbResult<Option<AKey>> {
        let writer = self.writer;
        let checks = writer.checks();

        let mut akey = AKey::ROOT;
        for name in path.names() {
            // The ACL authorizes the traversal, whether or not the directory blob is buffered.
            // A directory not yet granted `Access` has its inode decoded once, for both its ACL
            // and its MAC, which verifies an engine-read directory blob just below.
            let mut meta = None;
            if !checks.granted(akey, Rights::Access) {
                let (acl, mac, _sig) = read_meta(self.inodes()?, writer.target().id(), akey)?;
                perm::access::authorize(writer.principal(), akey, acl.as_ref(), Rights::Access)?;
                checks.grant(akey, Rights::Access);

                meta = Some((acl, mac));
            }

            // A directory buffered by this transaction's own writes is authoritative
            // and trusted: read the child from it, past the engine and its integrity
            // check (a buffered blob is sealed only at the commit-time flush).
            if writer.dirs().dirty()
                && let Some(found) = writer
                    .dirs()
                    .read(|dirs| dirs.get(&akey).map(|dir| dir.children.get(name.as_str()).copied()))
            {
                match found {
                    Some(child) => akey = child,
                    None => return Ok(None),
                }

                continue;
            }

            // Any other is read in place, out of the engine's page.
            let Some(page) = self.data.get(u128::from(akey)).engine()? else {
                return Ok(None);
            };

            // A tampered directory blob could redirect a name to another a-node:
            // verify each directory descended through, unless this transaction wrote it straight through,
            // its own state, trusted until the commit seals it, or verified it already.
            if !writer.dirs().unsealed_contains(akey) && !checks.verified(akey) {
                let (acl, mac) = match meta {
                    Some(meta) => meta,
                    None => {
                        let (acl, mac, _sig) = read_meta(self.inodes()?, writer.target().id(), akey)?;

                        (acl, mac)
                    }
                };

                self.check_mac(akey, page.value(), acl.as_ref(), mac)?;
            }

            let (kind, payload) = entry_split(page.value())?;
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

    /// Whether `akey` is a directory this transaction buffered.
    fn buffers_dir(&self, akey: AKey) -> bool {
        self.of_buffered_dir(akey, |_| ()).is_some()
    }

    /// What `read` makes of directory `akey` as this transaction buffered it, or `None` where it did not.
    fn of_buffered_dir<R>(&self, akey: AKey, read: impl FnOnce(&Directory) -> R) -> Option<R> {
        let dirs = self.writer.dirs();
        if !dirs.dirty() {
            return None;
        }

        dirs.read(|buffered| buffered.get(&akey).map(read))
    }

    /// Hands `read` the entry of `akey` where it stands: in the write-back cache, for a file that it buffered,
    /// or else in the engine's page. `None` if the a-node is absent.
    /// The caller first looks for a directory that the transaction buffered, which has no entry before the commit
    /// (see [`of_buffered_dir`](Self::of_buffered_dir)).
    fn read_in_place<R>(&self, akey: AKey, read: impl FnOnce(&[u8]) -> AdbResult<R>) -> AdbResult<Option<R>> {
        if let Some(entry) = self.writer.dirs().file_get(akey) {
            return read(&entry).map(Some);
        }

        with_entry(&self.data, akey, read)
    }

    /// Whether ACL enforcement applies — a protected database written as an
    /// authenticated user, not an unrestricted handle. (A guest cannot write.)
    #[cfg(feature = "permissions")]
    fn enforced(&self) -> bool {
        !matches!(self.writer.principal(), Principal::Unrestricted)
    }

    /// Verifies a-node `akey`'s integrity tag over `entry` and its current ACL, so that a writer's own read-back —
    /// a read of the transaction, or one through a mutable accessor ([`read_value_at`](WriteTxn::read_value_at)) —
    /// detects a blob altered outside the library rather than silently returning, or re-sealing over, it.
    /// Its ACL and MAC come from a **single** decode of its inode,
    /// the one that authorized the read when it did not hold `Access` on `akey` yet.
    /// A no-op unless this handle is an authenticated user holding the integrity key.
    #[cfg(feature = "permissions")]
    fn verify_entry(&self, akey: AKey, entry: &[u8]) -> AdbResult<()> {
        if !matches!(self.writer.principal(), Principal::User(_)) {
            // no-coverage:start — `verify` skips a handle with no key before it gets here
            return Ok(());
            // no-coverage:stop
        }

        let kept = self.pending.borrow_mut().take_if(|(pending, ..)| *pending == akey);
        let (acl, mac) = match kept {
            Some((_, acl, mac)) => (acl, mac),
            None => {
                // The slot holds only the a-node of the latest authorization:
                // another one's inode here means a read authorized it between `akey`'s authorization and verification.
                debug_assert!(
                    self.pending.borrow().is_none(),
                    "an a-node was authorized between the authorization and the verification of another"
                );

                let (acl, mac, _sig) = read_meta(self.inodes()?, self.writer.target().id(), akey)?;

                (acl, mac)
            }
        };

        self.check_mac(akey, entry, acl.as_ref(), mac)
    }

    /// Checks `akey`'s keyed MAC over `entry`, given its ACL and MAC the caller has
    /// **already decoded**, and remembers a match for the rest of the transaction.
    /// A no-op unless this handle is an authenticated user — the
    /// only writer that holds the key (a guest cannot write).
    #[cfg(feature = "permissions")]
    fn check_mac(&self, akey: AKey, entry: &[u8], acl: Option<&Acl>, mac: Option<[u8; 32]>) -> AdbResult<()> {
        let Principal::User(session) = self.writer.principal() else {
            // no-coverage:start — only a writer holding the key, an authenticated user, gets here
            return Ok(());
            // no-coverage:stop
        };

        let acl = acl.map_or_default(|acl| acl.encode());
        let expected = perm::integrity::mac_value(session.key(), self.writer.target().id(), akey, entry, &acl);

        match mac {
            Some(mac) if perm::integrity::ct_eq(&mac, &expected) => {
                self.writer.checks().mark_verified(akey);

                Ok(())
            }
            _ => Err(AdbError::Tampered(format!(
                "integrity check failed for an a-node in table '{}'",
                self.writer.target().table_ref().name
            ))),
        }
    }
}

impl Directories for OwnState<'_> {
    fn head(&self, akey: AKey) -> AdbResult<Option<Head>> {
        if let Some(parent) = self.of_buffered_dir(akey, |dir| dir.parent) {
            return Ok(Some(Head {
                kind: EntryKind::Dir,
                parent,
            }));
        }

        self.read_in_place(akey, read_head)
    }

    fn directories(&self) -> AdbResult<HashSet<AKey>> {
        let mut directories = directories_of(&self.data)?;

        // The engine does not hold yet the directories that this transaction created and buffered.
        self.writer.dirs().read(|buffered| directories.extend(buffered.keys()));

        Ok(directories)
    }

    fn name_in(&self, dir: AKey, akey: AKey) -> AdbResult<Option<SmolStr>> {
        let named = |dir: &Directory| {
            dir.children
                .iter()
                .find(|&(_, child)| *child == akey)
                .map(|(name, _)| name.clone())
        };

        match self.of_buffered_dir(dir, named) {
            Some(name) => Ok(name),
            None => Ok(self.read_in_place(dir, |entry| name_in_entry(entry, akey))?.flatten()),
        }
    }

    fn held_by(&self, dir: AKey, among: &HashSet<AKey>) -> AdbResult<Vec<AKey>> {
        let held = |dir: &Directory| {
            dir.children
                .values()
                .copied()
                .filter(|child| among.contains(child))
                .collect()
        };

        match self.of_buffered_dir(dir, held) {
            Some(held) => Ok(held),
            None => Ok(self
                .read_in_place(dir, |entry| held_by_entry(entry, among))?
                .unwrap_or_default()),
        }
    }
}

impl Grab for OwnState<'_> {
    fn table_id(&self) -> &str {
        self.writer.target().id()
    }

    fn name_of_table(&self, id: &str) -> AdbResult<Option<String>> {
        let own = self.writer.target();
        if id != own.id() {
            return self.writer.committed()?.name_of_table(id);
        }

        // The latest version may lack this one. No other transaction renames it before this one ends.
        Ok(Some(own.name().to_string()))
    }

    fn resolve(&self, path: &APath) -> AdbResult<Option<AKey>> {
        // Under `permissions`, an enforced handle walks with a per-directory ACL check.
        #[cfg(feature = "permissions")]
        if self.enforced() {
            return self.walk_enforced(path);
        }

        // A reader on this transaction must see directories buffered by its own
        // uncommitted writes, so the walk consults the write-back cache per segment.
        self.walk(path)
    }

    fn entry_blob(&self, akey: AKey) -> AdbResult<Option<EntryBlob<'_>>> {
        let dirs = self.writer.dirs();

        // A directory buffered in this transaction has no engine blob yet;
        // encode it as the cache holds it so a read (an `ls`) sees the current state.
        if dirs.dirty()
            && let Some(blob) = dirs.read(|buffered| buffered.get(&akey).map(Directory::entry))
        {
            return Ok(Some(EntryBlob::owned(blob)));
        }

        // A file edited in this transaction lives in the buffer (trusted, sealed only
        // at commit), so a read over this transaction's own state sees the edit.
        if let Some(entry) = dirs.file_get(akey) {
            return Ok(Some(EntryBlob::buffered(entry)));
        }

        // Any other entry is the engine's, borrowed in place for the span of the read.
        Ok(self.data.get(u128::from(akey)).engine()?.map(EntryBlob::page))
    }

    fn entry_kind(&self, akey: AKey) -> AdbResult<Option<EntryKind>> {
        // A buffered directory is known as one without being encoded,
        // and a buffered file's tag is read where the buffer holds it.
        if self.buffers_dir(akey) {
            return Ok(Some(EntryKind::Dir));
        }

        if let Some(entry) = self.writer.dirs().file_get(akey) {
            return Ok(Some(get_entry_kind(&entry)?));
        }

        // Any other entry's tag is read in place, out of the engine's page.
        fetch_entry_kind(&self.data, akey)
    }

    fn format(&self) -> &'static dyn Format {
        self.writer.format()
    }

    fn root_depth(&self) -> Depth {
        self.writer.root_depth()
    }

    fn lookup_index(&self, index: &str) -> AdbResult<Option<IndexEntry>> {
        let meta = self.writer.txn().open_table(META_TABLE).engine()?;

        registry::lookup(&meta, self.writer.target().id(), index)
    }

    fn scan_index(&self, rows: &Span, backward: bool, visit: &mut RowVisitor<'_>) -> AdbResult<()> {
        let index_table = self.writer.txn().open_table(INDEX_TABLE).engine()?;

        scan::each_row_of(&index_table, rows, backward, visit)
    }

    fn names_of(&self, pattern: &Pattern, scope: &APath, wanted: HashSet<AKey>) -> AdbResult<HashMap<AKey, Names>> {
        // No directory is buffered here: a table with an index has each of its mutations written straight through.
        pattern.names_of(&self.data, scope, wanted)
    }

    #[cfg(feature = "permissions")]
    fn principal(&self) -> &Principal {
        self.writer.principal()
    }

    #[cfg(feature = "permissions")]
    fn authorize(&self, akey: AKey, needed: Rights) -> AdbResult<()> {
        // What an earlier authorization kept is for a verification that did not come, its entry being absent:
        // drop it, so that the slot only ever holds the a-node of the latest authorization.
        self.pending.take();

        // A grade granted earlier in the transaction answers the check of any weaker one,
        // until a change of the a-node's ACL forgets it.
        let checks = self.writer.checks();
        if !self.enforced() || checks.granted(akey, needed) {
            return Ok(());
        }

        // One decode of the inode yields both the ACL and the MAC:
        // the MAC is kept for the verification that follows, unless the a-node needs none.
        let (acl, mac, _sig) = read_meta(self.inodes()?, self.writer.target().id(), akey)?;
        perm::access::authorize(self.writer.principal(), akey, acl.as_ref(), needed)?;

        checks.grant(akey, needed);
        if self.verifies(akey) {
            self.pending.replace(Some((akey, acl, mac)));
        }

        Ok(())
    }

    #[cfg(feature = "permissions")]
    fn verifies(&self, akey: AKey) -> bool {
        // Only a writer holding the integrity key checks a tag,
        // and never on an entry this transaction buffered or wrote straight through:
        // that is its own trusted state, whose tags are sealed only at commit.
        // Nor on one it verified already: its entry and its ACL have not changed since.
        matches!(self.writer.principal(), Principal::User(_))
            && !self.buffers_dir(akey)
            && !self.writer.dirs().file_contains(akey)
            && !self.writer.dirs().unsealed_contains(akey)
            && !self.writer.checks().verified(akey)
    }

    #[cfg(feature = "permissions")]
    fn verify(&self, akey: AKey, blob: &[u8]) -> AdbResult<()> {
        if !self.verifies(akey) {
            return Ok(());
        }

        self.verify_entry(akey, blob)
    }

    #[cfg(feature = "permissions")]
    fn acl_of(&self, akey: AKey) -> AdbResult<Option<Acl>> {
        read_acl(self.inodes()?, self.writer.target().id(), akey)
    }

    #[cfg(feature = "permissions")]
    fn gid_of(&self, group: &str) -> AdbResult<Option<u32>> {
        let meta = self.writer.txn().open_table(META_TABLE).engine()?;

        perm::store::gid_of(&meta, group)
    }

    #[cfg(feature = "permissions")]
    fn user_name(&self, uid: u32) -> AdbResult<Option<String>> {
        let meta = self.writer.txn().open_table(META_TABLE).engine()?;

        perm::store::name_of_user(&meta, uid)
    }

    #[cfg(feature = "permissions")]
    fn group_name(&self, gid: u32) -> AdbResult<Option<String>> {
        let meta = self.writer.txn().open_table(META_TABLE).engine()?;

        perm::store::name_of_group(&meta, gid)
    }

    #[cfg(feature = "entry-timestamps")]
    fn record_accesses(&self, akeys: &[AKey]) {
        self.writer.record_accesses(akeys);
    }

    #[cfg(feature = "entry-timestamps")]
    fn timestamps_of(&self, akey: AKey) -> AdbResult<Option<NodeTimestamps>> {
        read_timestamps(self.inodes()?, self.writer.target().id(), akey)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{data::Scalar, path::VPath, ArborDb};

    #[test]
    fn a_read_takes_the_buffered_entries_where_the_write_back_cache_holds_them() {
        let db = ArborDb::create_in_memory().unwrap();
        let table = db.open_table("t").unwrap();
        let n = APath::parse("d/n").unwrap();

        {
            let w = table.write().unwrap();
            w.store::<i64>("d/n", &1).unwrap();
            w.commit().unwrap();
        }

        // On an index-free database, linking a child buffers its directory,
        // and editing an existing file buffers its entry.
        let w = table.write().unwrap();
        w.store::<i64>("d/m", &2).unwrap();
        w.put_scalar_at(&n, None, &VPath::root(), Scalar::I64(5)).unwrap();

        let state = w.own_state().unwrap();
        let dir = state.walk(&APath::parse("d").unwrap()).unwrap().unwrap();
        let file = state.walk(&n).unwrap().unwrap();
        let fresh = state.walk(&APath::parse("d/m").unwrap()).unwrap().unwrap();

        // The write-back cache holds the directory and the edited file, but not the fresh file: it writes through.
        assert!(state.buffers_dir(dir));
        assert!(w.dirs().file_get(fresh).is_none());
        let buffered = w.dirs().file_get(file).unwrap();

        // The buffered file is shared, not copied; a directory is known as one without being encoded.
        let blob = state.entry_blob(file).unwrap().unwrap();
        assert_eq!(blob.as_ptr(), buffered.as_ptr());
        assert_eq!(state.entry_kind(file).unwrap(), Some(EntryKind::File));
        assert_eq!(state.entry_kind(dir).unwrap(), Some(EntryKind::Dir));

        // Any other entry's kind is read from the engine's page.
        assert_eq!(state.entry_kind(fresh).unwrap(), Some(EntryKind::File));
        assert_eq!(state.entry_kind(AKey::generate()).unwrap(), None);

        // Once the read is over, the transaction writes again.
        drop(blob);
        drop(state);

        w.store::<i64>("d/o", &3).unwrap();
        assert_eq!(w.get_as::<i64>("d/n", "").unwrap(), Some(5));
        assert_eq!(w.get_as::<i64>("d/m", "").unwrap(), Some(2));
    }

    #[cfg(feature = "permissions")]
    #[test]
    fn an_authorization_keeps_the_inode_it_decodes_for_the_verification_that_follows_it() {
        use std::assert_matches;

        let db = ArborDb::create_in_memory().unwrap().change_password("pw").unwrap();
        let table = db.open_table("t").unwrap();
        let n = APath::parse("d/n").unwrap();

        {
            let w = table.write().unwrap();
            w.store::<i64>("d/n", &1).unwrap();
            w.store::<i64>("d/m", &2).unwrap();
            w.commit().unwrap();
        }

        let w = table.write().unwrap();
        let state = w.own_state().unwrap();
        let file = state.resolve(&n).unwrap().unwrap();
        let other = state.resolve(&APath::parse("d/m").unwrap()).unwrap().unwrap();

        // The authorization of a file still to verify keeps its ACL and MAC.
        state.authorize(file, Rights::Access).unwrap();
        assert_matches!(*state.pending.borrow(), Some((pending, _, Some(_))) if pending == file);

        // The file's verification takes them, and remembers the match.
        state.verify(file, &state.entry_blob(file).unwrap().unwrap()).unwrap();
        assert!(w.checks().verified(file));
        assert!(state.pending.borrow().is_none());

        // A file verified already keeps nothing: no verification follows its authorization.
        state.authorize(file, Rights::Modify).unwrap();
        assert!(state.pending.borrow().is_none());

        // An authorization whose verification does not come has what it kept dropped by the next one,
        // even one the transaction granted already, so that the verification after it finds the slot empty.
        state.authorize(other, Rights::Access).unwrap();
        assert!(state.pending.borrow().is_some());
        state.authorize(file, Rights::Access).unwrap();
        assert!(state.pending.borrow().is_none());

        state.verify(other, &state.entry_blob(other).unwrap().unwrap()).unwrap();
        assert!(w.checks().verified(other));
    }

    #[cfg(all(feature = "permissions", debug_assertions))]
    #[test]
    #[should_panic(expected = "an a-node was authorized between the authorization and the verification of another")]
    fn a_verification_after_another_a_node_s_authorization_fails_a_debug_assertion() {
        let db = ArborDb::create_in_memory().unwrap().change_password("pw").unwrap();
        let table = db.open_table("t").unwrap();

        {
            let w = table.write().unwrap();
            w.store::<i64>("d/n", &1).unwrap();
            w.store::<i64>("d/m", &2).unwrap();
            w.commit().unwrap();
        }

        let w = table.write().unwrap();
        let state = w.own_state().unwrap();
        let file = state.resolve(&APath::parse("d/n").unwrap()).unwrap().unwrap();
        let other = state.resolve(&APath::parse("d/m").unwrap()).unwrap().unwrap();

        // Authorizing `file` and `other` before verifying `file` interleaves their checks.
        state.authorize(file, Rights::Access).unwrap();
        state.authorize(other, Rights::Access).unwrap();
        let _ = state.verify(file, &state.entry_blob(file).unwrap().unwrap());
    }
}
