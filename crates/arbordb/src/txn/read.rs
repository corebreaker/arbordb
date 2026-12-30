//! The opaque read transaction: a consistent snapshot of one table.

use std::sync::Arc;

use super::{
    query::{IndexQuery, QueryTxn},
    grab::{self, Grab},
    rooted::RootedRead,
    snapshot::{SnapshotState, SnapshotTable, TableReads},
};

use crate::{
    data::{AData, ARef, AValue, Scalar},
    db::{DbInner, Snapshot},
    entry::{Entry, EntryKind},
    error::AdbResult,
    path::{APath, At, IntoArborPath, IntoLocation, IntoValuePath},
    tables::TableState,
    value::Value,
    AKey,
    FKey,
};

#[cfg(feature = "permissions")]
use crate::{
    acl::{AclClass, Rights},
    perm::Principal,
};

#[cfg(feature = "entry-timestamps")]
use crate::inode::NodeTimestamps;

/// A read transaction over one table — a consistent, concurrent snapshot.
///
/// It keeps its database open for as long as it lives, as a handle does:
/// a function may hand out a snapshot of a database that it opened itself,
/// and a thread read on once every [`ArborDb`](crate::ArborDb) and every [`Table`](crate::Table) of it is dropped.
/// The file of the database stays locked meanwhile, and no [compaction](crate::ArborDb::compact) of it runs.
///
/// Each read takes the path of a file or a directory, its [key](AKey), which leads to it wherever it is moved,
/// or a [link](FKey), which leads so to a value of any table ([`IntoLocation`]).
/// [`key_of`](Self::key_of) tells the key, [`link`](Self::link) makes the link,
/// and [`path_of`](Self::path_of) tells the path that either leads to.
/// By a link, a read goes to its table as that one stood when this snapshot began.
///
/// A key or a link that leads to nothing, since what had it is removed, is read as a path where nothing stands.
/// Under `permissions`, a read by either asks for the rights that the read by the path does:
/// it fails with [`PermissionDenied`](crate::AdbError::PermissionDenied) where the principal may not go down
/// each directory that leads there, and never answers that nothing is there.
///
/// By a key or a link, a read finds the entry at once, whatever the depth.
/// It has to find the directories that lead there through a [view](Self::rooted),
/// and, under `permissions`, for any user but the master one, as `path_of` does:
/// in a database that ArborDb 1.0 created, a pass over the whole table finds them.
///
/// Path resolution and hot reads of small a-nodes are amortized through the table's shared caches,
/// tagged with the snapshot's `generation` so a stale entry reads as a miss;
/// any other read borrows the engine's page in place, copying nothing.
/// A read that needs nothing but an a-node's kind — `kind`, `exists`, each child of an `ls` —
/// caches that kind alone, never the entry.
/// The value/filesystem read methods are thin wrappers over the shared `Grab` surface.
pub struct ReadTxn {
    /// What the snapshot keeps of its own table, where each read goes but one by a link to another table.
    own:      TableReads,
    /// What its tables share. It must stay the last field: it is what keeps the database open.
    snapshot: SnapshotState,
}

impl ReadTxn {
    /// The transaction that reads `table` in `snapshot`, begun on the database `inner`.
    pub(crate) fn new(
        snapshot: Snapshot,
        table: Arc<TableState>,
        inner: Arc<DbInner>,
        #[cfg(feature = "permissions")] principal: Arc<Principal>,
    ) -> Self {
        Self {
            own:      TableReads::new(table),
            snapshot: SnapshotState::new(
                snapshot,
                inner,
                #[cfg(feature = "permissions")]
                principal,
            ),
        }
    }

    /// Its own table, for one read of it.
    #[inline]
    pub(crate) fn own_table(&self) -> SnapshotTable<'_> {
        SnapshotTable::new(&self.snapshot, &self.own)
    }

    /// Has `read` go to what `location` tells, in the table that holds it (see [`in_table_of`](Self::in_table_of)).
    #[inline]
    pub(crate) fn read_at<R>(
        &self,
        location: impl IntoLocation,
        read: impl FnOnce(&dyn Grab, At<'_>) -> AdbResult<R>,
    ) -> AdbResult<R> {
        // It is read where it was written: a `?` would move it, which takes longer than to follow it down.
        match location.into_location() {
            Ok(ref location) => self.in_table_of(location.at(), read),
            Err(error) => Err(error),
        }
    }

    /// Has `read` go to what `at` tells, in the table that holds it: its own one, or another one,
    /// where a link leads there. Where the version that it reads has no such table, `read` finds nothing in its own.
    #[inline]
    fn in_table_of<R>(&self, at: At<'_>, read: impl FnOnce(&dyn Grab, At<'_>) -> AdbResult<R>) -> AdbResult<R> {
        let linked = match at.other_table(self.own.table_id()) {
            Some(id) => self.snapshot.linked(id)?,
            None => None,
        };

        let reads = linked.as_deref().unwrap_or(&self.own);

        read(&SnapshotTable::new(&self.snapshot, reads), at)
    }

    /// The path of what `location` tells from the root of a view, at `view`, as [`path_of`](Self::path_of) gives it.
    pub(super) fn path_in(&self, view: &APath, location: impl IntoLocation) -> AdbResult<Option<APath>> {
        grab::path_of(&self.own_table(), location.into_location()?.at(), view)
    }

    /// The key of the file or the directory at `path`, or `None` if nothing is there.
    ///
    /// It is the identity of what stands there, which it keeps where it is moved, and where another value is stored
    /// over that of the file. A copy has a key of its own, and so has what is stored where something else was removed.
    /// It means something in its table alone, and is no secret: it gives no right.
    ///
    /// It asks for the rights that a `load` does, and reads no value: it records no access under `entry-timestamps`.
    pub fn key_of(&self, path: impl IntoArborPath) -> AdbResult<Option<AKey>> {
        grab::key_of(&self.own_table(), path)
    }

    /// The path of the file or the directory at `location`, a key or a link most often, or `None` if nothing is there.
    ///
    /// Give it to any call of a [`WriteTxn`](crate::txn::WriteTxn) that writes, which takes a path alone.
    /// It asks for the rights that a `load` does, and reads no value: it records no access under `entry-timestamps`.
    ///
    /// Errors with [`CannotAccess`](crate::AdbError::CannotAccess) for a link to another table, whatever stands there:
    /// a path does not tell its table, and leads to something else in this one.
    ///
    /// It goes up from one directory to the next, looking in each one for the name of what it holds:
    /// in a database that ArborDb 1.0 created, it finds them by a pass over the whole table.
    pub fn path_of(&self, location: impl IntoLocation) -> AdbResult<Option<APath>> {
        self.path_in(&APath::root(), location)
    }

    /// The link to the value of the file at `location`, for another value to hold it, or `None` if nothing is there.
    /// Errors if `location` names a directory, which holds no value.
    ///
    /// The link leads to that value for as long as it is stored, wherever it is moved:
    /// [`follow`](Self::follow) loads it as a `T`, which nothing checks before.
    /// Of another link, it makes the same one, whichever table that one leads to.
    ///
    /// It asks for the rights that a `load` does, and reads no value: it records no access under `entry-timestamps`.
    pub fn link<T>(&self, location: impl IntoLocation) -> AdbResult<Option<FKey<T>>> {
        self.read_at(location, grab::link)
    }

    /// Loads the value that `link` leads to, as the type that the link tells,
    /// whichever table of the database holds it, as of this snapshot.
    ///
    /// Errors with [`LinkedValueNotFound`](crate::AdbError::LinkedValueNotFound) once the value is removed,
    /// or its table deleted: a snapshot begun before still finds it.
    /// A [`load`](Self::load) by the link answers `None` then, and loads the type that it is told.
    ///
    /// It asks for the same rights as that `load`, those on each directory that leads to the value included,
    /// and records an access of its file under `entry-timestamps`.
    /// It loads nothing that the value links to in turn: each of its links is followed by a call of its own.
    pub fn follow<T: AData>(&self, link: &FKey<T>) -> AdbResult<T> {
        self.in_table_of(At::from(link), grab::follow)
    }

    /// Loads a typed value from the file at `location`, or `None` if absent. Errors if
    /// `location` names a directory.
    pub fn load<T: AData>(&self, location: impl IntoLocation) -> AdbResult<Option<T>> {
        self.read_at(location, grab::load)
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
        self.read_at(location, grab::load_serde_value)
    }

    /// Loads the whole dynamic [`Value`] stored in the file at `location`, or `None` if
    /// there is nothing there. Errors if `location` names a directory.
    pub fn load_value(&self, location: impl IntoLocation) -> AdbResult<Option<Value>> {
        self.read_at(location, grab::load_value)
    }

    /// Opens a read accessor over the file at `location`, navigating its value blob
    /// zero-copy. `None` if the file is absent; errors if `location` names a directory.
    /// The accessor holds its own copy of the blob, so it may outlive the transaction.
    ///
    /// It checks the bytes that it reads, and no others: it may read a field of a value corrupted elsewhere,
    /// until its reads have taken several times the bytes of the value. It then checks the whole of it,
    /// and each of its reads fails from then on where the value is corrupted ([`Corrupt`](crate::AdbError::Corrupt)).
    pub fn fetch<A: ARef<'static>>(&self, location: impl IntoLocation) -> AdbResult<Option<A>> {
        self.read_at(location, grab::fetch)
    }

    /// Reads the scalar at `at` inside the file at `location`, navigating the value
    /// blob zero-copy. `None` if the file or the inner path is absent, or if the
    /// inner path does not land on a scalar leaf.
    pub fn get(&self, location: impl IntoLocation, at: impl IntoValuePath) -> AdbResult<Option<Scalar>> {
        self.read_at(location, |table, file| grab::get(table, file, at))
    }

    /// Reads a typed scalar at `at` inside the file at `location`.
    pub fn get_as<V: AValue>(&self, location: impl IntoLocation, at: impl IntoValuePath) -> AdbResult<Option<V>> {
        self.read_at(location, |table, file| grab::get_as(table, file, at))
    }

    /// The filesystem kind (file or directory) at `location`, or `None` if absent.
    pub fn kind(&self, location: impl IntoLocation) -> AdbResult<Option<EntryKind>> {
        self.read_at(location, grab::kind)
    }

    /// Whether a file or directory exists at `location`.
    pub fn exists(&self, location: impl IntoLocation) -> AdbResult<bool> {
        self.read_at(location, grab::exists)
    }

    /// Lists the direct children of the directory at `location`, each with its name, its kind
    /// and its key, in name order. Errors if `location` names a file, or if nothing is there.
    pub fn ls(&self, location: impl IntoLocation) -> AdbResult<Vec<Entry>> {
        self.read_at(location, grab::ls)
    }

    /// The created / modified / accessed timestamps of the a-node at `location`, or
    /// `None` if the a-node is absent or has no recorded metadata yet (for instance
    /// an a-node last written by a binary built without `entry-timestamps`).
    ///
    /// The `accessed` field reflects committed access times; a read in the current
    /// snapshot is buffered and persisted later (see the crate docs), so it may lag.
    #[cfg(feature = "entry-timestamps")]
    pub fn times(&self, location: impl IntoLocation) -> AdbResult<Option<NodeTimestamps>> {
        self.read_at(location, grab::times)
    }

    /// The [`Rights`] the file or directory at `location` grants `class`.
    ///
    /// Returns [`Rights::None`] when the a-node has no ACL (a non-protected database,
    /// the special root, or a node predating protection) or when a
    /// [`Group`](AclClass::Group) names one the a-node is not in. Errors if nothing exists at `location`:
    /// with [`ValueNotFound`](crate::AdbError::ValueNotFound) for a path,
    /// with [`KeyNotFound`](crate::AdbError::KeyNotFound) for a key,
    /// and with [`LinkedValueNotFound`](crate::AdbError::LinkedValueNotFound) for a link. Read
    /// the owner's name and the group list with [`owner`](Self::owner) and
    /// [`groups`](Self::groups).
    #[cfg(feature = "permissions")]
    pub fn get_acl(&self, location: impl IntoLocation, class: AclClass) -> AdbResult<Rights> {
        self.read_at(location, |table, at| grab::get_acl(table, at, class))
    }

    /// The name of the owner of the file or directory at `location`, or `None` if the
    /// a-node is absent or has no ACL. Falls back to the numeric id if the owning user
    /// is no longer in the store.
    #[cfg(feature = "permissions")]
    pub fn owner(&self, location: impl IntoLocation) -> AdbResult<Option<String>> {
        self.read_at(location, grab::owner)
    }

    /// The names of the groups the file or directory at `location` belongs to, sorted;
    /// empty when the a-node is absent, has no ACL, or is in no group.
    #[cfg(feature = "permissions")]
    pub fn groups(&self, location: impl IntoLocation) -> AdbResult<Vec<String>> {
        self.read_at(location, grab::groups)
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
    /// By a [key](AKey) or a [link](FKey), it finds what stands at `root`, or below it, and nothing else.
    pub fn rooted(&self, root: impl IntoArborPath) -> AdbResult<RootedRead<'_>> {
        Ok(RootedRead::new(self, root.into_arbor_path()?))
    }
}

#[cfg(feature = "entry-timestamps")]
impl Drop for ReadTxn {
    /// Deposits the access times that this snapshot recorded in its own table:
    /// its state deposits those of the tables that links led it to.
    fn drop(&mut self) {
        self.snapshot.deposit_accesses(&self.own);
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::*;
    use crate::{
        cache::{BlobCacheLimits, PathCache},
        ArborDb,
    };

    impl ReadTxn {
        /// The caches of its table.
        fn cache(&self) -> &PathCache {
            self.own_table().cache()
        }

        /// The generation of the version that it reads.
        fn generation(&self) -> u64 {
            self.own_table().generation()
        }
    }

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
                    .get_path(r.generation(), &APath::parse("small").unwrap())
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
            assert_eq!(r.cache().blob_generation(), r.generation());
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
        assert!(!again.own.has_opened());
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
        assert!(!again.own.has_opened());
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
