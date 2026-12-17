//! The database handle and the database-wide shared state behind it.

use crate::{
    error::{AdbError, AdbResult},
    cache::{BlobCacheLimits, PathCache},
    engine::EngineDb,
};

use redb::WriteTransaction;
use std::{
    collections::HashMap,
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        Arc,
        Mutex,
        RwLock,
    },
};

/// Database-wide shared state, held behind an [`Arc`] so an
/// [`ArborDb`](crate::ArborDb) is cheap to clone and share across threads.
pub(crate) struct DbInner {
    /// The underlying storage-engine handle: opened to be written, or read-only,
    /// where the system refuses to let this process write the file.
    db:                             EngineDb,
    /// The database-wide version counter, bumped on every committed write.
    generation:                     AtomicU64,
    /// Serializes a read's `(snapshot, generation)` capture against a commit's
    /// `(commit, generation bump)` so a snapshot never borrows another version.
    version_lock:                   RwLock<()>,
    /// Per-table caches, created lazily on first use.
    caches:                         Mutex<HashMap<String, Arc<PathCache>>>,
    /// How much each table's blob cache keeps.
    blob_cache:                     BlobCacheLimits,
    /// Whether any secondary index exists anywhere in the database. Primed at open
    /// and set on index creation; lets a mutation on an index-free database skip the
    /// registry read entirely. Only ever set (never cleared), so it is a conservative
    /// hint — a stale `true` merely takes the slower, still-correct path.
    has_indexes:                    AtomicBool,
    /// Whether the file records the `unique-nulls-distinct` requirement. Primed at
    /// open and set once a commit records it, so only the first commit writing a
    /// unique-index entry that keeps its `Null` distinct updates `$metadata`. Only ever
    /// set (never cleared): a `true` is exact, while a stale `false` merely records the
    /// requirement again, which is idempotent.
    requires_unique_nulls_distinct: AtomicBool,

    /// Buffered a-node access times awaiting a flush to `$inodes`: reads record here
    /// (cheap, in memory) and a committed write or an explicit flush persists them.
    /// Keyed by `(table, a-node)`, valued by the latest access time (epoch millis).
    #[cfg(feature = "entry-timestamps")]
    access_log: Mutex<HashMap<(String, crate::AKey), i64>>,
}

impl DbInner {
    /// Bundles a fresh engine handle with its shared coordination state.
    pub(super) fn new(
        db: EngineDb,
        generation: AtomicU64,
        version_lock: RwLock<()>,
        caches: Mutex<HashMap<String, Arc<PathCache>>>,
        blob_cache: BlobCacheLimits,
        has_indexes: AtomicBool,
        requires_unique_nulls_distinct: AtomicBool,
    ) -> Self {
        Self {
            db,
            generation,
            version_lock,
            caches,
            blob_cache,
            has_indexes,
            requires_unique_nulls_distinct,
            #[cfg(feature = "entry-timestamps")]
            access_log: Mutex::new(HashMap::new()),
        }
    }

    /// The underlying engine handle.
    pub(crate) fn db(&self) -> &EngineDb {
        &self.db
    }

    /// The current generation (bumped on every committed write).
    pub(crate) fn generation(&self) -> u64 {
        self.generation.load(Ordering::Acquire)
    }

    /// Commits `txn` and moves the database on to a new generation, atomically against
    /// a read's `(snapshot, generation)` capture, then retires every table's cached
    /// entries of the older generations — which no new snapshot reads.
    pub(crate) fn commit(&self, txn: WriteTransaction) -> AdbResult<()> {
        let generation = {
            let _guard = self
                .version_lock
                .write()
                // no-coverage:start — only runs if the lock was poisoned by a panicking holder
                .map_err(|_| AdbError::CannotAccess(String::from("the version lock was poisoned")))?;
            // no-coverage:stop

            txn.commit()?;

            self.generation.fetch_add(1, Ordering::AcqRel) + 1
        };

        // Outside the version lock: a reader beginning meanwhile already sees the new
        // generation, and the caches never serve it anything older.
        self.retire_caches(generation);

        Ok(())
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
    /// checks before reading the registry (a `false` is exact: no index exists).
    pub(crate) fn has_any_index(&self) -> bool {
        self.has_indexes.load(Ordering::Acquire)
    }

    /// Records that a secondary index now exists, so later mutations take the
    /// index-maintaining path.
    pub(crate) fn mark_has_index(&self) {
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

    /// The lock serializing a read's `(snapshot, generation)` capture against a
    /// commit's `(commit, generation bump)`.
    pub(crate) fn version_lock(&self) -> &RwLock<()> {
        &self.version_lock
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
            .or_insert_with(|| Arc::new(PathCache::new(self.blob_cache)));

        Ok(Arc::clone(cache))
    }

    /// Buffers access times for `table`'s nodes, keeping the latest time per a-node.
    /// Called when a read transaction ends; best-effort (a poisoned lock drops the
    /// batch rather than propagating, since access times are advisory).
    #[cfg(feature = "entry-timestamps")]
    pub(crate) fn deposit_access(&self, table: &str, entries: Vec<(crate::AKey, i64)>) {
        if entries.is_empty() {
            return;
        }

        let Ok(mut log) = self.access_log.lock() else {
            // no-coverage:start — only runs if a lock was poisoned by a panicking holder
            return;
            // no-coverage:stop
        };

        for (akey, when) in entries {
            log.entry((table.to_string(), akey))
                .and_modify(|current| *current = (*current).max(when))
                .or_insert(when);
        }
    }

    /// Drains every buffered access time, for a flush into `$inodes`.
    #[cfg(feature = "entry-timestamps")]
    pub(crate) fn drain_access_log(&self) -> Vec<((String, crate::AKey), i64)> {
        match self.access_log.lock() {
            Ok(mut log) => log.drain().collect(),
            // no-coverage:start — only runs if a lock was poisoned by a panicking holder
            Err(_) => Vec::new(),
            // no-coverage:stop
        }
    }
}
