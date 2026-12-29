//! The database handle and the database-wide shared state behind it.

use std::{
    collections::HashMap,
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        Arc,
        Mutex,
        RwLock,
        RwLockReadGuard,
        RwLockWriteGuard,
    },
};

use redb::WriteTransaction;

use super::{Settings, Snapshot};
use crate::{
    error::{AdbError, AdbResult},
    cache::PathCache,
    codec::Depth,
    engine::{EngineDb, Format},
};

/// Database-wide shared state, held behind an [`Arc`] so an
/// [`ArborDb`](crate::ArborDb) is cheap to clone and share across threads.
pub(crate) struct DbInner {
    /// The underlying storage-engine handle, under the version lock: nothing reaches it but through that lock.
    ///
    /// The lock serializes a read's `(snapshot, generation)` capture against a commit's
    /// `(commit, generation bump)`, so a snapshot never borrows another version
    /// (see [`begin_read`](Self::begin_read)).
    /// It gives the database to a compaction alone, from its beginning to its end (see [`compact`](Self::compact)).
    ///
    /// None of its holders waits for a transaction to end, whose commit would wait for the lock in turn:
    /// a writer that waits for another one keeps the [`Arc`], and lets the lock go
    /// (see [`begin_write`](Self::begin_write)).
    db:                             RwLock<Arc<EngineDb>>,
    /// Whether the database is opened read-only, where the system refuses to let this process write the file:
    /// told without the version lock, since it never changes.
    read_only:                      bool,
    /// The on-disk format of the database, which it keeps for life: what a write puts in the entry of an a-node.
    format:                         &'static dyn Format,
    /// The database-wide version counter, bumped on every committed write.
    generation:                     AtomicU64,
    /// Per-table caches, created lazily on first use.
    caches:                         Mutex<HashMap<String, Arc<PathCache>>>,
    /// What the application chose when it opened the database.
    settings:                       Settings,
    /// Whether any secondary index exists anywhere in the database. Primed at open,
    /// and set by each registration of an index, before it commits ([`mark_has_index`](Self::mark_has_index));
    /// lets a mutation on an index-free database skip the registry read entirely.
    /// Only ever set (never cleared), so it is a conservative hint —
    /// a stale `true` merely takes the slower, still-correct path.
    has_indexes:                    AtomicBool,
    /// Whether the file records the `unique-nulls-distinct` requirement. Primed at
    /// open and set once a commit records it, so only the first commit writing a
    /// unique-index entry that keeps its `Null` distinct updates `$metadata`. Only ever
    /// set (never cleared): a `true` is exact, while a stale `false` merely records the
    /// requirement again, which is idempotent.
    requires_unique_nulls_distinct: AtomicBool,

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

/// Buffered access times, keyed by table, then by a-node, valued by the latest access time (epoch millis):
/// a deposit looks its table up once, and keys each a-node by its key alone.
#[cfg(feature = "entry-timestamps")]
pub(crate) type AccessLog = HashMap<String, HashMap<crate::AKey, i64>>;

impl DbInner {
    /// Bundles a fresh engine handle with its shared coordination state.
    pub(super) fn new(
        db: EngineDb,
        format: &'static dyn Format,
        generation: AtomicU64,
        caches: Mutex<HashMap<String, Arc<PathCache>>>,
        settings: Settings,
        has_indexes: AtomicBool,
        requires_unique_nulls_distinct: AtomicBool,
    ) -> Self {
        Self {
            read_only: db.is_read_only(),
            db: RwLock::new(Arc::new(db)),
            format,
            generation,
            caches,
            settings,
            has_indexes,
            requires_unique_nulls_distinct,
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

    /// A snapshot of `db`, the engine's database, for a caller that holds the version lock,
    /// so that no commit moves the generation on meanwhile.
    fn snapshot(&self, db: &EngineDb) -> AdbResult<Snapshot> {
        Ok(Snapshot {
            txn:                                        db.begin_read()?,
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

    /// Commits `txn` and moves the database on to a new generation, atomically against
    /// a read's `(snapshot, generation)` capture, then retires every table's cached
    /// entries of the older generations — which no new snapshot reads.
    pub(crate) fn commit(&self, txn: WriteTransaction) -> AdbResult<()> {
        self.commit_bumping(txn, || ())
    }

    /// Commits `txn`, which changes the users, the groups or the protection of the database, as
    /// [`commit`](Self::commit) does, and moves the database on to a new epoch of its principals first, under the
    /// version lock: a snapshot that reads the change reads the new epoch,
    /// and a writer that begins once the commit releases the write lock finds it.
    /// Returns the new epoch, at which a principal that the change made is current.
    #[cfg(feature = "permissions")]
    pub(crate) fn commit_principals(&self, txn: WriteTransaction) -> AdbResult<u64> {
        self.commit_bumping(txn, || self.principals.fetch_add(1, Ordering::AcqRel) + 1)
    }

    /// Commits `txn` under the version lock, after `bump`, whose result it returns,
    /// then moves the database on to a new generation and retires the caches of the older ones.
    fn commit_bumping<T>(&self, txn: WriteTransaction, bump: impl FnOnce() -> T) -> AdbResult<T> {
        let (bumped, generation) = {
            let _guard = self.alone()?;

            // Bumped before the commit, which releases the write lock: a writer that takes it next sees the bump.
            // A commit that fails leaves it bumped, which costs a principal loaded again, that finds what it held.
            let bumped = bump();
            txn.commit()?;

            (bumped, self.generation.fetch_add(1, Ordering::AcqRel) + 1)
        };

        // Outside the version lock: a reader beginning meanwhile already sees the new
        // generation, and the caches never serve it anything older.
        self.retire_caches(generation);

        Ok(bumped)
    }

    /// Retires every table's cached entries older than `generation`. Best-effort: a
    /// poisoned registry skips it, since a lookup only ever hits under its own
    /// generation anyway.
    fn retire_caches(&self, generation: u64) {
        // The registry lock is released before any cache lets its entries go.
        let caches: Vec<Arc<PathCache>> = match self.caches.lock() {
            Ok(caches) => caches.values().cloned().collect(),
            // no-coverage:start — only runs if a lock was poisoned by a panicking holder
            Err(_) => return,
            // no-coverage:stop
        };

        for cache in caches {
            cache.retire(generation);
        }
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

    /// Whether the file is known to record the `unique-nulls-distinct` requirement
    /// (a `true` is exact; a `false` may be stale).
    pub(crate) fn requires_unique_nulls_distinct(&self) -> bool {
        self.requires_unique_nulls_distinct.load(Ordering::Acquire)
    }

    /// Records that a committed transaction recorded the `unique-nulls-distinct`
    /// requirement, so later commits skip the `$metadata` update.
    pub(crate) fn mark_requires_unique_nulls_distinct(&self) {
        self.requires_unique_nulls_distinct.store(true, Ordering::Release);
    }

    /// The shared cache for table `name`, created on first use.
    pub(crate) fn cache(&self, name: &str) -> AdbResult<Arc<PathCache>> {
        let mut caches = self
            .caches
            .lock()
            // no-coverage:start — only runs if the lock was poisoned by a panicking holder
            .map_err(|_| AdbError::CannotAccess(String::from("the cache registry lock was poisoned")))?;
        // no-coverage:stop

        let cache = caches
            .entry(name.to_string())
            .or_insert_with(|| Arc::new(PathCache::new(self.settings.blob_cache)));

        Ok(Arc::clone(cache))
    }

    /// Buffers the access times that a read snapshot recorded in `table`, keeping the latest time per a-node.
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

    /// Buffers an access of each of `akeys` in `table`, all at `when`, keeping the latest time per a-node:
    /// how a write transaction records its reads, for its commit to persist them.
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
    // The name of the table is copied once, when its first access time is buffered.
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
    use std::{assert_matches, thread};

    use super::*;
    use crate::engine::bootstrap_metadata;

    #[cfg(feature = "entry-timestamps")]
    use crate::AKey;

    /// The shared state of a fresh in-memory database.
    fn inner() -> DbInner {
        let db = EngineDb::create_in_memory().unwrap();
        let format = bootstrap_metadata(&db).unwrap();

        DbInner::new(
            db,
            format,
            AtomicU64::new(0),
            Mutex::new(HashMap::new()),
            Settings::default(),
            AtomicBool::new(false),
            AtomicBool::new(false),
        )
    }

    #[test]
    fn a_writer_that_waits_for_another_one_keeps_a_compaction_from_running() {
        let inner = inner();
        let first = inner.begin_write().unwrap();

        thread::scope(|scope| {
            let second = scope.spawn(|| inner.begin_write().map(drop));

            // The second writer shares the engine's database once it waits for the first one.
            while Arc::strong_count(&inner.shared().unwrap()) == 1 {
                thread::yield_now();
            }

            assert_matches!(inner.compact(|_| Ok(())), Err(AdbError::TransactionInProgress));

            // It waits without the version lock, which the commit of the first one takes.
            inner.commit(first).unwrap();
            second.join().unwrap().unwrap();
        });

        assert_matches!(inner.compact(|_| Ok(())), Ok(false));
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
