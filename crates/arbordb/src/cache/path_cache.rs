//! [`PathCache`]: one table's caches — path resolutions, entry blobs up to a size limit, a-node kinds and,
//! on a protected database, inode bytes and MAC verifications —
//! each holding a single database generation (see [`Generational`]).

use std::{
    borrow::Borrow,
    hash::Hash,
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc,
        Mutex,
    },
};

use super::{
    generational::{Generational, Retired},
    BlobCacheLimits,
};
use crate::{
    entry::EntryKind,
    error::{AdbError, AdbResult},
    path::APath,
    AKey,
};

/// Capacity of the path-resolution cache, in entries.
const PATH_CAPACITY: usize = 64 * 1024;

/// Capacity of the kind cache, in entries.
const KIND_CAPACITY: usize = 64 * 1024;

/// Capacity of the inode-bytes cache, in entries (protected databases only).
#[cfg(feature = "permissions")]
const INODE_CAPACITY: usize = 16 * 1024;

/// One table's caches, shared across that table's read transactions.
pub(crate) struct PathCache {
    /// The newest generation any cache below has been shown — a lock-free summary, so
    /// a stale snapshot finds out without locking that the caches no longer serve it.
    newest:      AtomicU64,
    /// The path-resolution cache (`APath` → `AKey`).
    paths:       Mutex<Generational<APath, AKey>>,
    /// The entry-blob cache (`AKey` → a copy of an entry's bytes). Bounded by its size
    /// alone: each entry also weighs its bookkeeping, so no count of entries is needed
    /// to keep tiny ones from piling up.
    blobs:       Mutex<Generational<AKey, Arc<[u8]>>>,
    /// Which entries the blob cache keeps a copy of. Any other is read in place, out
    /// of the engine's page, on every read — and never copied.
    blob_limits: BlobCacheLimits,
    /// The kind cache (`AKey` → [`EntryKind`]): the kind of each a-node read from its entry's tag alone,
    /// so that a read needing nothing else — `kind`, `exists`, each child of an `ls` — never copies the entry.
    kinds:       Mutex<Generational<AKey, EntryKind>>,

    /// The inode-bytes cache (`AKey` → raw `$inodes` blob). Holds only the undecoded,
    /// principal-independent metadata bytes, so it is sound to share across
    /// principals — the ACL check and integrity verify still run per read on the
    /// reading principal (a protected database only).
    #[cfg(feature = "permissions")]
    inodes: Mutex<Generational<AKey, Arc<Vec<u8>>>>,

    /// The `AKey`s an authenticated reader has already MAC-verified this generation.
    /// Within a generation the snapshot is immutable (redb MVCC), so re-verifying the
    /// same blob is redundant; the keyed MAC is keyed by the database-global integrity
    /// key, so the outcome is principal-independent and this may be shared. Empty
    /// after a reopen, so at-rest tampering is still caught on first read. Populated
    /// only on the authenticated-user (keyed-MAC) path — never for a guest, whose
    /// signature check depends on its (possibly pinned) public key.
    #[cfg(feature = "permissions")]
    verified_macs: Mutex<Generational<AKey, ()>>,
}

impl PathCache {
    /// A fresh, empty set of caches, the blob cache bounded by `limits`.
    pub(crate) fn new(limits: BlobCacheLimits) -> Self {
        Self {
            newest:                                        AtomicU64::new(0),
            paths:                                         Mutex::new(Generational::new(PATH_CAPACITY)),
            blobs:                                         Mutex::new(
                Generational::new(usize::MAX)
                    .with_budget(limits.size, |blob: &Arc<[u8]>| BlobCacheLimits::weight(blob.len())),
            ),
            blob_limits:                                   limits,
            kinds:                                         Mutex::new(Generational::new(KIND_CAPACITY)),
            #[cfg(feature = "permissions")]
            inodes:                                        Mutex::new(Generational::new(INODE_CAPACITY)),
            #[cfg(feature = "permissions")]
            verified_macs:                                 Mutex::new(Generational::new(INODE_CAPACITY)),
        }
    }

    /// The key `path` resolved to under `generation`, if cached.
    pub(crate) fn get_path(&self, generation: u64, path: &APath) -> AdbResult<Option<AKey>> {
        self.lookup(&self.paths, generation, path, |akey| *akey)
    }

    /// Records that `path` resolves to `akey` under `generation`.
    pub(crate) fn put_path(&self, generation: u64, path: APath, akey: AKey) -> AdbResult<()> {
        self.put(&self.paths, generation, path, akey)
    }

    /// Whether the blob cache would keep a copy of an entry of `len` bytes read under
    /// `generation` — one within its size limit, read by a snapshot the caches still
    /// serve. Any other entry is read in place, out of the engine's page, rather than
    /// copied.
    pub(crate) fn admits_blob(&self, generation: u64, len: usize) -> bool {
        self.blob_limits.admits(len) && self.serves(generation)
    }

    /// The cached copy of `akey`'s entry under `generation`, if present.
    pub(crate) fn get_blob(&self, generation: u64, akey: AKey) -> AdbResult<Option<Arc<[u8]>>> {
        self.lookup(&self.blobs, generation, &akey, Arc::clone)
    }

    /// Caches a copy of `akey`'s entry under `generation` — one the cache
    /// [admits](Self::admits_blob).
    pub(crate) fn put_blob(&self, generation: u64, akey: AKey, blob: Arc<[u8]>) -> AdbResult<()> {
        self.put(&self.blobs, generation, akey, blob)
    }

    /// The cached kind of `akey` under `generation`, if present.
    pub(crate) fn get_kind(&self, generation: u64, akey: AKey) -> AdbResult<Option<EntryKind>> {
        self.lookup(&self.kinds, generation, &akey, |kind| *kind)
    }

    /// Caches the kind of `akey`, read under `generation` from its entry's tag.
    pub(crate) fn put_kind(&self, generation: u64, akey: AKey, kind: EntryKind) -> AdbResult<()> {
        self.put(&self.kinds, generation, akey, kind)
    }

    /// The cached raw inode blob for `akey` under `generation`, if present.
    #[cfg(feature = "permissions")]
    pub(crate) fn get_inode(&self, generation: u64, akey: AKey) -> AdbResult<Option<Arc<Vec<u8>>>> {
        self.lookup(&self.inodes, generation, &akey, Arc::clone)
    }

    /// Caches the raw inode blob `bytes` for `akey` under `generation`.
    #[cfg(feature = "permissions")]
    pub(crate) fn put_inode(&self, generation: u64, akey: AKey, bytes: Arc<Vec<u8>>) -> AdbResult<()> {
        self.put(&self.inodes, generation, akey, bytes)
    }

    /// Whether `akey`'s blob was already MAC-verified under `generation`.
    #[cfg(feature = "permissions")]
    pub(crate) fn get_mac_verified(&self, generation: u64, akey: AKey) -> AdbResult<bool> {
        Ok(self.lookup(&self.verified_macs, generation, &akey, |_| ())?.is_some())
    }

    /// Records that `akey`'s blob has been MAC-verified under `generation`.
    #[cfg(feature = "permissions")]
    pub(crate) fn put_mac_verified(&self, generation: u64, akey: AKey) -> AdbResult<()> {
        self.put(&self.verified_macs, generation, akey, ())
    }

    /// Retires every entry read before `generation` — called once a commit has moved
    /// the database on to it, so the stale entries go at once rather than as the LRUs
    /// churn.
    ///
    /// Best-effort: a poisoned cache is skipped. Nothing stale is ever served either
    /// way, since a lookup hits only under its own generation.
    pub(crate) fn retire(&self, generation: u64) {
        self.newest.fetch_max(generation, Ordering::AcqRel);

        // Each lock is released as soon as its cache has moved on; what it held is
        // dropped only at the end, with no lock held.
        let _paths = Self::retire_one(&self.paths, generation);
        let _blobs = Self::retire_one(&self.blobs, generation);
        let _kinds = Self::retire_one(&self.kinds, generation);

        #[cfg(feature = "permissions")]
        let _inodes = Self::retire_one(&self.inodes, generation);
        #[cfg(feature = "permissions")]
        let _verified = Self::retire_one(&self.verified_macs, generation);
    }

    /// Whether these caches still serve a snapshot of `generation`: false once they
    /// have moved on to a newer one, which retired everything they held for it and
    /// refuses its entries from then on.
    fn serves(&self, generation: u64) -> bool {
        generation >= self.newest.load(Ordering::Acquire)
    }

    /// Looks `key` up in `cache` under `generation`, mapping a hit through `read`
    /// while the lock is held. Misses at once, without locking, once the caches no
    /// longer serve `generation`.
    fn lookup<K, V, Q, T>(
        &self,
        cache: &Mutex<Generational<K, V>>,
        generation: u64,
        key: &Q,
        read: impl FnOnce(&V) -> T,
    ) -> AdbResult<Option<T>>
    where
        K: Hash + Eq + Borrow<Q>,
        Q: Hash + Eq + ?Sized, {
        if !self.serves(generation) {
            return Ok(None);
        }

        let mut held = cache.lock().map_err(AdbError::poisoned)?;

        Ok(held.get(generation, key).map(read))
    }

    /// Caches `value` for `key` under `generation` in `cache`, dropping whatever a
    /// newer generation retired only once the lock is released. Skipped at once,
    /// without locking, once the caches no longer serve `generation`.
    fn put<K: Hash + Eq, V>(
        &self,
        cache: &Mutex<Generational<K, V>>,
        generation: u64,
        key: K,
        value: V,
    ) -> AdbResult<()> {
        if !self.serves(generation) {
            return Ok(());
        }

        let retired = cache.lock().map_err(AdbError::poisoned)?.put(generation, key, value);
        self.newest.fetch_max(generation, Ordering::AcqRel);

        drop(retired);

        Ok(())
    }

    /// Moves `cache` on to `generation`, handing back what it retired (nothing if its
    /// lock is poisoned).
    fn retire_one<K: Hash + Eq, V>(cache: &Mutex<Generational<K, V>>, generation: u64) -> Retired<K, V> {
        cache.lock().ok().and_then(|mut held| held.retire(generation))
    }

    /// The number of cached blobs and their total weight (see
    /// [`BlobCacheLimits::weight`]).
    #[cfg(test)]
    pub(crate) fn blob_usage(&self) -> (usize, usize) {
        let blobs = self.blobs.lock().unwrap();

        (blobs.len(), blobs.weight())
    }

    /// The generation the blob cache holds.
    #[cfg(test)]
    pub(crate) fn blob_generation(&self) -> u64 {
        self.blobs.lock().unwrap().generation()
    }

    /// The number of cached kinds.
    #[cfg(test)]
    pub(crate) fn kind_count(&self) -> usize {
        self.kinds.lock().unwrap().len()
    }
}

#[cfg(test)]
mod tests {
    use std::{
        assert_matches,
        panic::{self, AssertUnwindSafe},
    };

    use super::*;

    fn blob(len: usize) -> Arc<[u8]> {
        Arc::from(vec![0u8; len])
    }

    /// Caches whose blob cache keeps entries of up to `max_entry` bytes, within `size`.
    fn caches(max_entry: usize, size: usize) -> PathCache {
        PathCache::new(BlobCacheLimits {
            max_entry,
            size,
        })
    }

    #[test]
    fn only_entries_within_the_limits_of_a_served_snapshot_are_admitted() {
        let cache = caches(100, 1_000);

        assert!(cache.admits_blob(1, 1));
        assert!(cache.admits_blob(1, 100));
        assert!(!cache.admits_blob(1, 101));

        // Once the caches have moved on, an older snapshot's entries are read in place.
        cache.retire(2);
        assert!(!cache.admits_blob(1, 1));
        assert!(cache.admits_blob(2, 1));
    }

    #[test]
    fn the_blob_cache_holds_its_size_at_most() {
        let size = 10 * BlobCacheLimits::weight(100);
        let cache = caches(100, size);

        // One more maximal entry than the size fits evicts the oldest.
        for i in 0..=10 {
            cache.put_blob(1, AKey::from(i), blob(100)).unwrap();
        }

        assert_eq!(cache.blob_usage(), (10, size));
        assert_eq!(cache.get_blob(1, AKey::from(0)).unwrap(), None);
        assert!(cache.get_blob(1, AKey::from(10)).unwrap().is_some());
    }

    #[test]
    fn tiny_entries_count_their_bookkeeping_against_the_size() {
        let cache = caches(100, 4 * BlobCacheLimits::weight(1));

        // Four one-byte entries fill the cache, though they hold four bytes in all.
        for i in 0..8 {
            cache.put_blob(1, AKey::from(i), blob(1)).unwrap();
        }

        assert_eq!(cache.blob_usage(), (4, 4 * BlobCacheLimits::weight(1)));
    }

    #[test]
    fn retire_empties_every_cache_and_turns_older_snapshots_away() {
        let cache = caches(100, 1_000);
        let path = APath::parse("a/b").unwrap();
        let akey = AKey::from(7);

        cache.put_path(1, path.clone(), akey).unwrap();
        cache.put_blob(1, akey, blob(8)).unwrap();
        cache.put_kind(1, akey, EntryKind::File).unwrap();

        #[cfg(feature = "permissions")]
        {
            cache.put_inode(1, akey, Arc::new(vec![1, 2])).unwrap();
            cache.put_mac_verified(1, akey).unwrap();
        }

        assert!(cache.serves(1));
        assert_eq!(cache.get_path(1, &path).unwrap(), Some(akey));
        assert_eq!(cache.blob_usage(), (1, BlobCacheLimits::weight(8)));
        assert_eq!(cache.get_kind(1, akey).unwrap(), Some(EntryKind::File));

        cache.retire(2);

        // Generation 1 no longer has the caches, and they hold nothing of it.
        assert!(!cache.serves(1));
        assert!(cache.serves(2));
        assert_eq!(cache.blob_generation(), 2);
        assert_eq!(cache.blob_usage(), (0, 0));
        assert_eq!(cache.kind_count(), 0);
        assert_eq!(cache.get_path(1, &path).unwrap(), None);
        assert_eq!(cache.get_path(2, &path).unwrap(), None);
        assert_eq!(cache.get_kind(1, akey).unwrap(), None);

        #[cfg(feature = "permissions")]
        {
            assert_eq!(cache.get_inode(1, akey).unwrap(), None);
            assert!(!cache.get_mac_verified(1, akey).unwrap());
        }

        // A late insert from generation 1 is refused.
        cache.put_blob(1, akey, blob(8)).unwrap();
        assert_eq!(cache.blob_usage(), (0, 0));
    }

    #[test]
    fn a_newer_insert_moves_the_caches_on_without_a_retire() {
        let cache = caches(100, 1_000);
        cache.put_blob(1, AKey::from(1), blob(8)).unwrap();

        // A snapshot of generation 3 inserts before any commit's retire reached here.
        cache.put_blob(3, AKey::from(2), blob(4)).unwrap();

        assert!(!cache.serves(2));
        assert_eq!(cache.blob_generation(), 3);
        assert_eq!(cache.blob_usage(), (1, BlobCacheLimits::weight(4)));
    }

    #[test]
    fn a_snapshot_older_than_any_cache_is_turned_away_by_all() {
        let cache = caches(100, 1_000);
        let path = APath::parse("a").unwrap();
        cache.put_path(1, path.clone(), AKey::from(1)).unwrap();

        // Another cache moved on: the path cache still holds generation 1, but no
        // longer serves it.
        cache.put_blob(2, AKey::from(2), blob(4)).unwrap();

        assert_eq!(cache.get_path(1, &path).unwrap(), None);
        cache.put_path(1, APath::parse("b").unwrap(), AKey::from(3)).unwrap();
        assert_eq!(cache.paths.lock().unwrap().len(), 1);
    }

    #[test]
    fn a_cache_that_a_panic_left_by_halves_asks_for_the_database_to_be_opened_again() {
        let cache = caches(100, 1_000);
        let akey = AKey::from(1);

        let panicked = panic::catch_unwind(AssertUnwindSafe(|| {
            let _held = cache.kinds.lock().unwrap();
            panic!("the cache is changed by halves");
        }));
        assert!(panicked.is_err());

        for _ in 0..2 {
            assert_matches!(cache.get_kind(1, akey), Err(AdbError::ReopenRequired));
            assert_matches!(cache.put_kind(1, akey, EntryKind::File), Err(AdbError::ReopenRequired));
        }

        // The others still serve, and a commit retires what they hold.
        cache.put_blob(1, akey, blob(8)).unwrap();
        cache.retire(2);
        assert_eq!(cache.blob_usage(), (0, 0));
    }
}
