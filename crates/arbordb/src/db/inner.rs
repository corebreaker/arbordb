//! The database handle and the database-wide shared state behind it.

use std::sync::{
    atomic::{AtomicBool, AtomicU64, Ordering},
    Arc,
    RwLock,
    RwLockReadGuard,
    RwLockWriteGuard,
};

#[cfg(feature = "entry-timestamps")]
use std::{collections::HashMap, sync::Mutex};

use redb::{ReadTransaction, WriteTransaction};

use super::{Requirement, Settings, Snapshot};
use crate::{
    codec::Depth,
    constants::{FOREIGN_KEYS_FEATURE, STANDARD_SCALARS_FEATURE, UNIQUE_NULLS_DISTINCT_FEATURE},
    engine::{data_def, open_existing, EngineDb, EngineResult, Format, META_TABLE},
    error::{AdbError, AdbResult},
    tables::{self, Binding, TableMap, TableNames, TableState, Target},
};

/// Database-wide shared state, held behind an [`Arc`] so an
/// [`ArborDb`](crate::ArborDb) is cheap to clone and share across threads.
pub(crate) struct DbInner {
    /// The underlying storage-engine handle, under the version lock: nothing reaches it but through that lock.
    ///
    /// The lock serializes a read's `(snapshot, generation)` capture against a commit's
    /// `(commit, generation bump)`, so a snapshot never borrows another version
    /// (see [`begin_read`](Self::begin_read)).
    /// It does as much for what the name of a table leads to, which a commit changes with it (see [`tables`]):
    /// so nothing waits for this lock while it holds the bindings of the names.
    /// It gives the database to a compaction alone, from its beginning to its end (see [`compact`](Self::compact)).
    ///
    /// None of its holders waits for a transaction to end, whose commit would wait for the lock in turn:
    /// a writer that waits for another one keeps the [`Arc`], and lets the lock go
    /// (see [`begin_write`](Self::begin_write)).
    db:                    RwLock<Arc<EngineDb>>,
    /// Whether the database is opened read-only, where the system refuses to let this process write the file:
    /// told without the version lock, since it never changes.
    read_only:             bool,
    /// The on-disk format of the database, which it keeps for life: what a write puts in the entry of an a-node.
    format:                &'static dyn Format,
    /// The database-wide version counter, bumped on every committed write.
    generation:            AtomicU64,
    /// What the names of the tables lead to, each one from the first handle opened on it on.
    tables:                TableMap,
    /// What the application chose when it opened the database.
    settings:              Settings,
    /// Whether any secondary index exists anywhere in the database. Primed at open,
    /// and set by each registration of an index, before it commits ([`mark_has_index`](Self::mark_has_index));
    /// lets a mutation on an index-free database skip the registry read entirely.
    /// Only ever set (never cleared), so it is a conservative hint —
    /// a stale `true` merely takes the slower, still-correct path.
    has_indexes:           AtomicBool,
    /// The requirement of `unique-nulls-distinct`, once a unique index holds an entry that keeps its `Null` distinct.
    unique_nulls_distinct: Requirement,
    /// The requirement of `foreign-keys`, once a value holds a link ([`FKey`](crate::FKey)).
    foreign_keys:          Requirement,
    /// The requirement of `standard-scalars`, once a value holds a duration, a time or an address
    /// of the standard library.
    standard_scalars:      Requirement,

    /// Buffered a-node access times awaiting a flush to `$inodes`: reads record here
    /// (cheap, in memory) and a committed write or an explicit flush persists them.
    #[cfg(feature = "entry-timestamps")]
    access_log: Mutex<AccessLog>,

    /// The epoch of the principals, bumped by each commit that changes the users, the groups or the protection
    /// of the database ([`commit_principals`](Self::commit_principals)): a handle whose principal predates the epoch
    /// of a transaction it begins loads its principal again (see [`PrincipalCell`](crate::perm::PrincipalCell)).
    /// The engine locks a database file for one process, so this count sees every change made to it.
    #[cfg(feature = "permissions")]
    principals: AtomicU64,
}

/// Buffered access times, keyed by the identifier of a table, then by a-node,
/// valued by the latest access time (epoch millis): a deposit looks its table up once,
/// and keys each a-node by its key alone.
#[cfg(feature = "entry-timestamps")]
pub(crate) type AccessLog = HashMap<String, HashMap<crate::AKey, i64>>;

impl DbInner {
    /// Bundles a fresh engine handle with its shared coordination state:
    /// `features` are those that the file records as required.
    pub(super) fn new(
        db: EngineDb,
        format: &'static dyn Format,
        generation: AtomicU64,
        settings: Settings,
        has_indexes: AtomicBool,
        features: &[String],
    ) -> Self {
        Self {
            read_only: db.is_read_only(),
            db: RwLock::new(Arc::new(db)),
            format,
            generation,
            tables: TableMap::new(settings.blob_cache),
            settings,
            has_indexes,
            unique_nulls_distinct: Requirement::new(UNIQUE_NULLS_DISTINCT_FEATURE, features),
            foreign_keys: Requirement::new(FOREIGN_KEYS_FEATURE, features),
            standard_scalars: Requirement::new(STANDARD_SCALARS_FEATURE, features),
            #[cfg(feature = "entry-timestamps")]
            access_log: Mutex::new(HashMap::new()),
            #[cfg(feature = "permissions")]
            principals: AtomicU64::new(0),
        }
    }

    /// The engine's database, for a transaction to begin on it:
    /// the guard shares the version lock with those that begin meanwhile.
    fn shared(&self) -> AdbResult<RwLockReadGuard<'_, Arc<EngineDb>>> {
        self.db
            .read()
            // no-coverage:start — only runs if the lock was poisoned by a panicking holder
            .map_err(|_| AdbError::CannotAccess(String::from("the version lock was poisoned")))
        // no-coverage:stop
    }

    /// The engine's database, with the version lock for this caller alone:
    /// no snapshot begins, and no commit moves the generation on, before the guard is dropped.
    fn alone(&self) -> AdbResult<RwLockWriteGuard<'_, Arc<EngineDb>>> {
        self.db
            .write()
            // no-coverage:start — only runs if the lock was poisoned by a panicking holder
            .map_err(|_| AdbError::CannotAccess(String::from("the version lock was poisoned")))
        // no-coverage:stop
    }

    /// Whether a writer waits for the one that lives, as it does once it shares the engine's database
    /// (see [`begin_write`](Self::begin_write)).
    #[cfg(test)]
    pub(super) fn has_a_writer_that_waits(&self) -> bool {
        Arc::strong_count(&self.shared().unwrap()) > 1
    }

    /// Whether the database is opened read-only, so that it refuses every write.
    pub(crate) fn is_read_only(&self) -> bool {
        self.read_only
    }

    /// Requires a database that may be written:
    /// fails with [`PermissionDenied`](AdbError::PermissionDenied) on one opened read-only.
    pub(crate) fn require_writable(&self) -> AdbResult<()> {
        if self.read_only {
            return Err(EngineDb::read_only_refusal());
        }

        Ok(())
    }

    /// The on-disk format of the database.
    pub(crate) fn format(&self) -> &'static dyn Format {
        self.format
    }

    /// Where the root of each value of the database stands: a vnode stands at most as many steps below it
    /// as the application allows ([`ArborDbBuilder::max_depth`](crate::ArborDbBuilder::max_depth)).
    pub(crate) fn root_depth(&self) -> Depth {
        Depth::root(self.settings.max_depth)
    }

    /// The current generation (bumped on every committed write).
    pub(crate) fn generation(&self) -> u64 {
        self.generation.load(Ordering::Acquire)
    }

    /// The current epoch of the principals (bumped by each commit that changes the users,
    /// the groups or the protection of the database).
    #[cfg(feature = "permissions")]
    pub(crate) fn principals(&self) -> u64 {
        self.principals.load(Ordering::Acquire)
    }

    /// Begins a read snapshot, with the generation of the version it reads, and, under `permissions`,
    /// the epoch of its principals: all captured atomically against a commit's `(commit, bumps)`,
    /// so a snapshot never borrows another version's resolution, nor acts as another version's principal.
    pub(crate) fn begin_read(&self) -> AdbResult<Snapshot> {
        let db = self.shared()?;

        self.snapshot(&db)
    }

    /// Begins a read snapshot, as [`begin_read`](Self::begin_read) does, for a handle that `binding` leads to a table,
    /// and returns with it the table that the handle reads there: the vacant one, which holds nothing,
    /// while no table has the name that the handle was opened on.
    /// It fails with [`TableNotFound`](AdbError::TableNotFound) once the table of the handle was deleted.
    pub(crate) fn begin_read_of(&self, binding: &Binding) -> AdbResult<(Snapshot, Arc<TableState>)> {
        let db = self.shared()?;
        let table = binding.table()?.unwrap_or_else(|| self.tables.vacant());

        Ok((self.snapshot(&db)?, Arc::clone(table)))
    }

    /// A snapshot of `db`, the engine's database, for a caller that holds the version lock,
    /// so that no commit moves the generation on meanwhile.
    fn snapshot(&self, db: &EngineDb) -> AdbResult<Snapshot> {
        Ok(Snapshot {
            txn:                                        db.begin_read().engine()?,
            generation:                                 self.generation(),
            #[cfg(feature = "permissions")]
            principals:                                 self.principals(),
        })
    }

    /// Begins a write transaction, serialized against other writers:
    /// fails with [`PermissionDenied`](AdbError::PermissionDenied), and begins none, on a database opened read-only.
    pub(crate) fn begin_write(&self) -> AdbResult<WriteTransaction> {
        // The version lock is released before the wait for the writer that lives, whose commit takes it.
        let db = Arc::clone(&*self.shared()?);

        db.begin_write()
    }

    /// What the name `name` leads to, for a handle to be opened on it.
    pub(crate) fn binding(&self, name: &str) -> AdbResult<Arc<Binding>> {
        if let Some(binding) = self.tables.get(name)? {
            return Ok(binding);
        }

        // No commit changes the tables while this holds the version lock: what the snapshot tells of the name
        // is still so once the map holds it.
        let db = self.shared()?;
        let id = tables::find(&db.begin_read().engine()?, name)?;

        self.tables.add(name, id.as_deref())
    }

    /// The table whose identifier is `id`, for a read by a link that leads there to go through `txn`,
    /// a snapshot of the latest version of the database, or of an older one: `None` where that version holds none.
    /// Once a link led to the table, it is found with no look at that version, which may not hold it yet:
    /// the read then finds no entry there.
    ///
    /// The links to a table share its caches with the handles opened on it.
    /// A snapshot older than a rename of the table, or than its deletion, may read it with caches of its own:
    /// it has no use for the others, which hold the entries of a later version.
    pub(crate) fn linked_table(&self, txn: &ReadTransaction, id: &str) -> AdbResult<Option<Arc<TableState>>> {
        if let Some(table) = self.tables.linked(id)? {
            return Ok(Some(table));
        }

        if open_existing(txn, data_def(id))?.is_none() {
            return Ok(None);
        }

        let names = TableNames::load(&txn.open_table(META_TABLE).engine()?)?;
        let name = names.name_of_held(id)?;

        // The table is bound to its name first, where no handle was opened on it yet.
        self.binding(name)?;

        self.tables.link(id, name).map(Some)
    }

    /// The table that `txn` writes, a write transaction begun on a handle that `binding` leads to a table:
    /// the one of the handle, or one to create, while no table has the name that the handle was opened on.
    /// It fails with [`TableNotFound`](AdbError::TableNotFound) once the table of the handle was deleted.
    pub(crate) fn target(&self, txn: &WriteTransaction, binding: &Arc<Binding>) -> AdbResult<Target> {
        {
            // The commit that let this transaction in changes the binding once it has released the write lock,
            // under the version lock. No other one comes before this transaction ends.
            let _guard = self.shared()?;
            if let Some(table) = binding.table()? {
                return Ok(Target::existing(Arc::clone(table)));
            }
        }

        let name = binding.name();
        let id = TableNames::next_id(&txn.open_table(META_TABLE).engine()?, name)?;

        Ok(Target::fresh(self.tables.table(&id, name), Arc::clone(binding)))
    }

    /// Compacts the database, and returns whether its file is shorter than before ([`EngineDb::compact`]),
    /// once `allow` accepts the call, as of a snapshot of the database that it is given:
    /// this call holds the version lock from that snapshot to the end of the compaction,
    /// so that no change to the users, the groups or the protection of the database commits in between.
    /// `allow` begins no other transaction, which would wait for that lock without end.
    ///
    /// It refuses a database opened read-only before anything else ([`require_writable`](Self::require_writable)),
    /// and fails with [`TransactionInProgress`](AdbError::TransactionInProgress), and changes nothing,
    /// while a transaction lives, or waits for the writer that does.
    /// Those that would begin during the compaction wait for its end.
    ///
    /// It changes nothing that a snapshot reads, so it moves no generation on, and leaves the caches as they are:
    /// they hold copies of the entries, and no page of the engine.
    pub(crate) fn compact(&self, allow: impl FnOnce(Snapshot) -> AdbResult<()>) -> AdbResult<bool> {
        self.require_writable()?;

        let mut db = self.alone()?;
        allow(self.snapshot(&db)?)?;

        // A writer that waits for another one shares the engine's database (see `begin_write`).
        Arc::get_mut(&mut db).ok_or(AdbError::TransactionInProgress)?.compact()
    }

    /// Commits `txn`, which writes `target`, and moves the database on to a new generation, atomically against
    /// a read's `(snapshot, generation)` capture, then retires every table's cached
    /// entries of the older generations — which no new snapshot reads.
    /// Where it creates the table, the handles opened on its name lead to it from then on.
    pub(crate) fn commit(&self, txn: WriteTransaction, target: &Target) -> AdbResult<()> {
        self.commit_changing(txn, || Ok(()), |()| target.settle())?;

        Ok(())
    }

    /// Commits `txn`, which writes no table of the application, but access times, or the password of a user,
    /// as [`commit`](Self::commit) does.
    #[cfg(feature = "entry-timestamps")]
    pub(crate) fn commit_metadata(&self, txn: WriteTransaction) -> AdbResult<()> {
        self.commit_changing(txn, || Ok(()), |()| ())?;

        Ok(())
    }

    /// Commits `txn`, which gives the table named `name`, whose identifier is `id`, the name `new_name`,
    /// as [`commit`](Self::commit) does. The handles that led to the table still do,
    /// and those opened on its new name, which led to none, lead to it from then on.
    /// The bindings are held between the version lock and the commit, for the reasons that [`TableMap::hold`] tells.
    pub(crate) fn commit_rename(&self, txn: WriteTransaction, id: &str, name: &str, new_name: &str) -> AdbResult<()> {
        self.commit_changing(txn, || self.tables.hold(), |map| map.follow_rename(id, name, new_name))?;

        Ok(())
    }

    /// Commits `txn`, which deletes the table named `name`, as [`commit`](Self::commit) does.
    /// Each call through a handle that led to the table fails from then on.
    /// The bindings are held as [`commit_rename`](Self::commit_rename) holds them.
    pub(crate) fn commit_deletion(&self, txn: WriteTransaction, name: &str) -> AdbResult<()> {
        let (deleted, generation) =
            self.commit_changing(txn, || self.tables.hold(), |map| map.follow_deletion(name))?;

        // No name leads to the table any more, whose caches a snapshot begun before may still keep alive.
        if let Some(table) = deleted {
            table.cache().retire(generation);
        }

        Ok(())
    }

    /// Commits `txn`, which changes the users, the groups or the protection of the database, as
    /// [`commit`](Self::commit) does, and moves the database on to a new epoch of its principals first, under the
    /// version lock: a snapshot that reads the change reads the new epoch,
    /// and a writer that begins once the commit releases the write lock finds it.
    /// Returns the new epoch, at which a principal that the change made is current.
    #[cfg(feature = "permissions")]
    pub(crate) fn commit_principals(&self, txn: WriteTransaction) -> AdbResult<u64> {
        // Bumped before the commit, which releases the write lock: a writer that takes it next sees the bump.
        // A commit that fails leaves it bumped, which costs a principal loaded again, that finds what it held.
        let bump = || Ok(self.principals.fetch_add(1, Ordering::AcqRel) + 1);
        let (epoch, _) = self.commit_changing(txn, bump, |epoch| epoch)?;

        Ok(epoch)
    }

    /// Commits `txn` under the version lock, between `before` and `after`, then moves the database on to a new
    /// generation, which it returns with what `after` does, and retires the caches of the older ones.
    ///
    /// `before` does what a writer that waits for this commit must find, or whatever may fail:
    /// the commit releases the write lock, and nothing takes it back. `after`, which is handed what `before` returned,
    /// makes in memory the change that the commit made in the file: a commit that failed must leave it unmade.
    /// Whoever relies on it takes the version lock first, a writer included (see [`target`](Self::target)).
    fn commit_changing<T, U>(
        &self,
        txn: WriteTransaction,
        before: impl FnOnce() -> AdbResult<T>,
        after: impl FnOnce(T) -> U,
    ) -> AdbResult<(U, u64)> {
        let (changed, generation) = {
            let _guard = self.alone()?;

            let prepared = before()?;
            txn.commit().engine()?;

            (after(prepared), self.generation.fetch_add(1, Ordering::AcqRel) + 1)
        };

        // Outside the version lock: a reader beginning meanwhile already sees the new
        // generation, and the caches never serve it anything older.
        self.tables.retire_caches(generation);

        Ok((changed, generation))
    }

    /// Whether any secondary index might exist — a conservative hint the write path
    /// checks before reading the registry. To a write transaction, which keeps every other one out,
    /// a `false` is exact: no index exists, and none is registered for as long as it lives.
    pub(crate) fn has_any_index(&self) -> bool {
        self.has_indexes.load(Ordering::Acquire)
    }

    /// Marks the database as one that holds an index, so that later mutations take the index-maintaining path:
    /// `_registration` is the transaction that registers the index, about to commit.
    ///
    /// Its commit releases the write lock. Were the mark to come after, the writer that takes the lock next
    /// could still find none: it would maintain no index, and leave this one out of step with the data.
    /// So the mark asks for the transaction, which the commit consumes: made after the commit, it does not compile.
    /// A commit that fails leaves the mark behind, a hint that costs later mutations time alone.
    pub(crate) fn mark_has_index(&self, _registration: &WriteTransaction) {
        self.has_indexes.store(true, Ordering::Release);
    }

    /// The requirement of `unique-nulls-distinct`, for the commit of a transaction that wrote an entry
    /// of a unique index which keeps its `Null` distinct: ArborDb 1.0.0 would leave it stale once its entity changed.
    pub(crate) fn unique_nulls_distinct(&self) -> &Requirement {
        &self.unique_nulls_distinct
    }

    /// The requirement of `foreign-keys`, for the commit of a transaction that stored a value which holds a link:
    /// ArborDb 1.0.0 would find a scalar of an unknown type there, and take the value for a damaged one.
    pub(crate) fn foreign_keys(&self) -> &Requirement {
        &self.foreign_keys
    }

    /// The requirement of `standard-scalars`, for the commit of a transaction that stored a value which holds
    /// a duration, a time or an address of the standard library: ArborDb 1.0.0 would take it for a damaged one as well.
    pub(crate) fn standard_scalars(&self) -> &Requirement {
        &self.standard_scalars
    }

    /// Buffers the access times that a read snapshot recorded in the table whose identifier is `table`,
    /// keeping the latest time per a-node.
    /// Called when a read transaction ends; best-effort (a poisoned lock drops the
    /// batch rather than propagating, since access times are advisory).
    #[cfg(feature = "entry-timestamps")]
    pub(crate) fn deposit_access(&self, table: &str, mut times: HashMap<crate::AKey, i64>) {
        if times.is_empty() {
            return;
        }

        let Ok(mut log) = self.access_log.lock() else {
            // no-coverage:start — only runs if a lock was poisoned by a panicking holder
            return;
            // no-coverage:stop
        };

        // The smaller set merges into the larger one:
        // where the table has no access time buffered yet, those of the snapshot move in whole.
        let buffered = table_times(&mut log, table);
        if buffered.len() < times.len() {
            std::mem::swap(buffered, &mut times);
        }

        merge_times(buffered, times);
    }

    /// Buffers an access of each of `akeys` in the table whose identifier is `table`, all at `when`,
    /// keeping the latest time per a-node: how a write transaction records its reads, for its commit to persist them.
    /// Best-effort, as [`deposit_access`](Self::deposit_access) is.
    #[cfg(feature = "entry-timestamps")]
    pub(crate) fn deposit_accesses(&self, table: &str, akeys: &[crate::AKey], when: i64) {
        if akeys.is_empty() {
            return;
        }

        let Ok(mut log) = self.access_log.lock() else {
            // no-coverage:start — only runs if a lock was poisoned by a panicking holder
            return;
            // no-coverage:stop
        };

        merge_times(table_times(&mut log, table), akeys.iter().map(|&akey| (akey, when)));
    }

    /// Whether any access time awaits a flush into `$inodes`. Best-effort, as the log is:
    /// a poisoned lock reports none.
    #[cfg(feature = "entry-timestamps")]
    pub(crate) fn buffers_access_times(&self) -> bool {
        match self.access_log.lock() {
            Ok(log) => !log.is_empty(),
            // no-coverage:start — only runs if a lock was poisoned by a panicking holder
            Err(_) => false,
            // no-coverage:stop
        }
    }

    /// Drains every buffered access time, for a flush into `$inodes`.
    #[cfg(feature = "entry-timestamps")]
    pub(crate) fn drain_access_log(&self) -> AccessLog {
        match self.access_log.lock() {
            Ok(mut log) => std::mem::take(&mut *log),
            // no-coverage:start — only runs if a lock was poisoned by a panicking holder
            Err(_) => AccessLog::new(),
            // no-coverage:stop
        }
    }
}

/// The access times that `log` buffers for `table`, an empty set first where it buffers none.
#[cfg(feature = "entry-timestamps")]
fn table_times<'l>(log: &'l mut AccessLog, table: &str) -> &'l mut HashMap<crate::AKey, i64> {
    // The identifier of the table is copied once, when its first access time is buffered.
    if !log.contains_key(table) {
        log.insert(table.to_string(), HashMap::new());
    }

    log.get_mut(table)
        .expect("the access times of the table were just buffered")
}

/// Merges `times` into `into`, keeping the latest time per a-node.
#[cfg(feature = "entry-timestamps")]
fn merge_times(into: &mut HashMap<crate::AKey, i64>, times: impl IntoIterator<Item = (crate::AKey, i64)>) {
    for (akey, when) in times {
        into.entry(akey)
            .and_modify(|current| *current = (*current).max(when))
            .or_insert(when);
    }
}

#[cfg(test)]
mod tests {
    use std::{
        assert_matches,
        sync::{
            mpsc::{self, Receiver, Sender},
            Mutex,
        },
        thread,
        time::Duration,
    };

    use redb::{backends::InMemoryBackend, BackendError, Database, StorageBackend};

    use super::*;
    use crate::engine::bootstrap_metadata;

    #[cfg(feature = "entry-timestamps")]
    use crate::AKey;

    /// What lets another thread in, and what tells that it ended.
    type OtherThread = (Sender<()>, Receiver<()>);

    /// A storage in memory that stops the thread which reads it next, once,
    /// for as long as another thread takes to end, or 50 ms where that one waits in turn.
    #[derive(Debug)]
    struct Stopping {
        /// The storage.
        memory: InMemoryBackend,
        /// The other thread, until the storage has stopped one for it.
        other:  Arc<Mutex<Option<OtherThread>>>,
    }

    impl StorageBackend for Stopping {
        fn len(&self) -> Result<u64, BackendError> {
            self.memory.len()
        }

        fn read(&self, offset: u64, out: &mut [u8]) -> Result<(), BackendError> {
            let other = self.other.lock().unwrap().take();
            if let Some((lets_in, ended)) = other {
                lets_in.send(()).unwrap();
                let _ = ended.recv_timeout(Duration::from_millis(50));
            }

            self.memory.read(offset, out)
        }

        fn set_len(&self, len: u64) -> Result<(), BackendError> {
            self.memory.set_len(len)
        }

        fn sync_data(&self) -> Result<(), BackendError> {
            self.memory.sync_data()
        }

        fn write(&self, offset: u64, data: &[u8]) -> Result<(), BackendError> {
            self.memory.write(offset, data)
        }
    }

    /// The shared state of a fresh in-memory database.
    fn inner() -> DbInner {
        inner_of(EngineDb::create_in_memory().unwrap())
    }

    /// The shared state of `db`, a fresh database.
    fn inner_of(db: EngineDb) -> DbInner {
        let format = bootstrap_metadata(&db).unwrap();

        DbInner::new(
            db,
            format,
            AtomicU64::new(0),
            Settings::default(),
            AtomicBool::new(false),
            &[],
        )
    }

    #[test]
    fn a_writer_that_waits_for_another_one_keeps_a_compaction_from_running() {
        let inner = inner();
        let first = inner.begin_write().unwrap();

        thread::scope(|scope| {
            let second = scope.spawn(|| inner.begin_write().map(drop));

            while !inner.has_a_writer_that_waits() {
                thread::yield_now();
            }

            assert_matches!(inner.compact(|_| Ok(())), Err(AdbError::TransactionInProgress));

            // It waits without the version lock, which the commit of the first one takes.
            inner.commit_changing(first, || Ok(()), |()| ()).unwrap();
            second.join().unwrap().unwrap();
        });

        assert_matches!(inner.compact(|_| Ok(())), Ok(false));
    }

    /// The commit that creates a table, or deletes one, releases the write lock before it changes what the name
    /// of the table leads to. Whoever begins in between waits for that change, a writer included: it would otherwise
    /// create a second table of the name, or bring back the one that is gone.
    #[test]
    fn whoever_begins_as_a_commit_ends_finds_what_it_made_of_the_table() {
        /// Commits `txn` through `commit`, which changes a table of `inner` once `others_wait` has returned,
        /// and returns what a writer and a reader find there, each of which begins before the change:
        /// the identifier of the table, or `None` where the writer would create one, and the reader finds none.
        fn found(
            inner: &DbInner,
            binding: &Arc<Binding>,
            commit: impl FnOnce(&dyn Fn()),
        ) -> [AdbResult<Option<String>>; 2] {
            thread::scope(|scope| {
                let (lets_in, let_in) = mpsc::channel();

                let writer = scope.spawn(move || {
                    let txn = inner.begin_write()?;
                    lets_in.send(()).unwrap();
                    let target = inner.target(&txn, binding)?;

                    Ok((!target.is_new()).then(|| target.id().to_string()))
                });

                while !inner.has_a_writer_that_waits() {
                    thread::yield_now();
                }

                let (reads, begun) = mpsc::channel();
                let reader = scope.spawn(move || {
                    begun.recv().unwrap();
                    let (_, table) = inner.begin_read_of(binding)?;

                    Ok((!Arc::ptr_eq(&table, inner.tables.vacant())).then(|| table.id().to_string()))
                });

                commit(&|| {
                    let_in.recv().unwrap();
                    reads.send(()).unwrap();
                    thread::sleep(Duration::from_millis(50));
                });

                [writer.join().unwrap(), reader.join().unwrap()]
            })
        }

        let inner = inner();
        let binding = inner.binding("users").unwrap();

        // The creation: both find the table.
        let txn = inner.begin_write().unwrap();
        let target = inner.target(&txn, &binding).unwrap();
        drop(target.open(&txn).unwrap());

        let answers = found(&inner, &binding, |others_wait| {
            let create = |()| {
                others_wait();
                target.settle();
            };

            inner.commit_changing(txn, || Ok(()), create).unwrap();
        });
        for answer in answers {
            assert_eq!(answer.unwrap().as_deref(), Some("users"));
        }

        // The deletion: both fail.
        let txn = inner.begin_write().unwrap();
        tables::delete(&txn, "users").unwrap();

        let answers = found(&inner, &binding, |others_wait| {
            let delete = |map: tables::HeldNames<'_>| {
                others_wait();
                map.follow_deletion("users");
            };

            inner.commit_changing(txn, || inner.tables.hold(), delete).unwrap();
        });
        for answer in answers {
            assert_matches!(answer, Err(AdbError::TableNotFound { table }) if table == "users");
        }
    }

    /// The first handle opened on a name looks for its table in a snapshot, then notes what the name leads to.
    /// No commit comes in between: it would otherwise lead for good to a table that is gone, and create it again.
    #[test]
    fn a_handle_opened_on_a_table_that_is_deleted_meanwhile_leads_to_no_table() {
        let other = Arc::<Mutex<_>>::default();
        let storage = Stopping {
            memory: InMemoryBackend::new(),
            other:  Arc::clone(&other),
        };

        // The engine keeps no page in memory: it reads the storage each time that it looks for a table.
        let db = Database::builder().set_cache_size(0).create_with_backend(storage);
        let inner = &inner_of(EngineDb::Writable {
            db:   db.unwrap(),
            file: None,
        });

        let txn = inner.begin_write().unwrap();
        drop(txn.open_table(data_def("users")).unwrap());
        txn.commit().unwrap();

        let binding = thread::scope(|scope| {
            let (lets_in, let_in) = mpsc::channel();
            let (ends, ended) = mpsc::channel();

            let deletion = scope.spawn(move || {
                let_in.recv().expect("the storage is read");

                let txn = inner.begin_write().unwrap();
                tables::delete(&txn, "users").unwrap();
                inner.commit_deletion(txn, "users").unwrap();

                // The other thread waits no longer, where this one had to wait for it.
                let _ = ends.send(());
            });

            *other.lock().unwrap() = Some((lets_in, ended));
            let binding = inner.binding("users").unwrap();

            // Lets the deletion fail, rather than wait without end, where nothing was read.
            other.lock().unwrap().take();
            deletion.join().unwrap();

            binding
        });

        assert_matches!(
            inner.begin_read_of(&binding).map(drop),
            Err(AdbError::TableNotFound { table }) if table == "users"
        );
    }

    /// Whichever comes first, the caches of a table serve the links that lead there as they do its handles.
    #[test]
    fn a_link_leads_to_the_table_of_the_handles_opened_on_it_before_or_after() {
        let inner = inner();
        let txn = inner.begin_write().unwrap();
        for table in ["users", "pets"] {
            drop(txn.open_table(data_def(table)).unwrap());
        }
        txn.commit().unwrap();

        let handle = |name: &str| {
            let binding = inner.binding(name).unwrap();

            inner.begin_read_of(&binding).unwrap().1
        };
        let snapshot = inner.begin_read().unwrap();
        let link = |id: &str| inner.linked_table(&snapshot.txn, id).unwrap();

        let users = handle("users");
        assert!(Arc::ptr_eq(&users, &link("users").unwrap()));

        let pets = link("pets").unwrap();
        assert!(Arc::ptr_eq(&pets, &handle("pets")));
        assert!(Arc::ptr_eq(&pets, &link("pets").unwrap()));

        // The version holds no other one, whatever name a handle was opened on.
        let _ = handle("people");
        assert!(link("people").is_none());
    }

    #[cfg(feature = "entry-timestamps")]
    #[test]
    fn the_access_log_keeps_the_latest_time_of_each_a_node() {
        let inner = inner();
        let [a, b, c, d] = [1u128, 2, 3, 4].map(AKey::from);

        // A snapshot that read more a-nodes than the log buffers for its table takes the place of the log's set,
        // which merges into it: the newer of two times wins, whichever set holds it.
        inner.deposit_access("t", HashMap::from([(a, 5), (b, 5)]));
        inner.deposit_access("t", HashMap::from([(a, 3), (b, 8), (c, 4)]));

        // A smaller one merges into the log's set.
        inner.deposit_access("t", HashMap::from([(c, 9)]));
        inner.deposit_access("t", HashMap::from([(a, 1)]));

        // So do the reads of a writer, table by table; a deposit of nothing buffers no set.
        inner.deposit_accesses("t", &[b, d], 7);
        inner.deposit_accesses("u", &[a], 1);
        inner.deposit_accesses("v", &[], 6);
        inner.deposit_access("v", HashMap::new());

        let expected = AccessLog::from([
            (String::from("t"), HashMap::from([(a, 5), (b, 8), (c, 9), (d, 7)])),
            (String::from("u"), HashMap::from([(a, 1)])),
        ]);
        assert_eq!(inner.drain_access_log(), expected);

        // The drain leaves the log empty.
        assert!(inner.drain_access_log().is_empty());
    }
}
