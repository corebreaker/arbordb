//! [`PathCache`]: one table's caches — path resolutions, small entry blobs and, on a
//! protected database, inode bytes and MAC verifications — each holding a single
//! database generation (see [`Generational`]).

use super::generational::{Generational, Retired};
use crate::{
    error::{AdbError, AdbResult},
    path::APath,
    AKey,
};

use std::{
    borrow::Borrow,
    hash::Hash,
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc,
        Mutex,
        PoisonError,
    },
};

/// Capacity of the path-resolution cache, in entries.
const PATH_CAPACITY: usize = 64 * 1024;

/// Capacity of the entry-blob cache, in entries.
const BLOB_CAPACITY: usize = 16 * 1024;

/// The most bytes the entry-blob cache holds at once.
const BLOB_BUDGET: usize = 32 * 1024 * 1024;

/// The largest entry the blob cache keeps a copy of. A larger one is read in place,
/// out of the engine's page, on every read — and never copied.
const BLOB_MAX_LEN: usize = 16 * 1024;

/// Capacity of the inode-bytes cache, in entries (protected databases only).
#[cfg(feature = "permissions")]
const INODE_CAPACITY: usize = 16 * 1024;

/// One table's caches, shared across that table's read transactions.
pub(crate) struct PathCache {
    /// The newest generation any cache below has been shown — a lock-free summary, so
    /// a stale snapshot finds out without locking that the caches no longer serve it.
    newest: AtomicU64,
    /// The path-resolution cache (`APath` → `AKey`).
    paths:  Mutex<Generational<APath, AKey>>,
    /// The entry-blob cache (`AKey` → a copy of a small entry's bytes).
    blobs:  Mutex<Generational<AKey, Arc<[u8]>>>,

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
    /// A fresh, empty set of caches.
    pub(crate) fn new() -> Self {
        Self {
            newest:                                        AtomicU64::new(0),
            paths:                                         Mutex::new(Generational::new(PATH_CAPACITY)),
            blobs:                                         Mutex::new(
                Generational::new(BLOB_CAPACITY).with_budget(BLOB_BUDGET, |blob: &Arc<[u8]>| blob.len()),
            ),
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
    /// `generation` — a small one, read by a snapshot the caches still serve. Any other
    /// entry is read in place, out of the engine's page, rather than copied.
    pub(crate) fn admits_blob(&self, generation: u64, len: usize) -> bool {
        len <= BLOB_MAX_LEN && self.serves(generation)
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

        let mut held = cache.lock().map_err(Self::poisoned)?;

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

        let retired = cache.lock().map_err(Self::poisoned)?.put(generation, key, value);
        self.newest.fetch_max(generation, Ordering::AcqRel);

        drop(retired);

        Ok(())
    }

    /// Moves `cache` on to `generation`, handing back what it retired (nothing if its
    /// lock is poisoned).
    fn retire_one<K: Hash + Eq, V>(cache: &Mutex<Generational<K, V>>, generation: u64) -> Retired<K, V> {
        cache.lock().ok().and_then(|mut held| held.retire(generation))
    }

    /// Maps a poisoned cache lock to an [`AdbError`].
    fn poisoned<T>(_: PoisonError<T>) -> AdbError {
        // no-coverage:start — only runs if a lock was poisoned by a panicking holder
        AdbError::CannotAccess(String::from("a cache lock was poisoned"))
        // no-coverage:stop
    }

    /// The number of cached blobs and their total size, in bytes.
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
}

#[cfg(test)]
mod tests {
    use super::*;

    fn blob(len: usize) -> Arc<[u8]> {
        Arc::from(vec![0u8; len])
    }

    #[test]
    fn only_small_entries_of_a_served_snapshot_are_admitted() {
        let cache = PathCache::new();

        assert!(cache.admits_blob(1, 0));
        assert!(cache.admits_blob(1, BLOB_MAX_LEN));
        assert!(!cache.admits_blob(1, BLOB_MAX_LEN + 1));

        // Once the caches have moved on, an older snapshot's entries are read in place.
        cache.retire(2);
        assert!(!cache.admits_blob(1, 0));
        assert!(cache.admits_blob(2, 0));
    }

    #[test]
    fn the_blob_cache_holds_its_budget_at_most() {
        let cache = PathCache::new();
        let count = BLOB_BUDGET / BLOB_MAX_LEN;

        // One more maximal entry than the budget fits evicts the oldest.
        for i in 0..=count {
            cache.put_blob(1, AKey::from(i as u128), blob(BLOB_MAX_LEN)).unwrap();
        }

        assert_eq!(cache.blob_usage(), (count, BLOB_BUDGET));
        assert_eq!(cache.get_blob(1, AKey::from(0)).unwrap(), None);
        assert!(cache.get_blob(1, AKey::from(count as u128)).unwrap().is_some());
    }

    #[test]
    fn retire_empties_every_cache_and_turns_older_snapshots_away() {
        let cache = PathCache::new();
        let path = APath::parse("a/b").unwrap();
        let akey = AKey::from(7);

        cache.put_path(1, path.clone(), akey).unwrap();
        cache.put_blob(1, akey, blob(8)).unwrap();

        #[cfg(feature = "permissions")]
        {
            cache.put_inode(1, akey, Arc::new(vec![1, 2])).unwrap();
            cache.put_mac_verified(1, akey).unwrap();
        }

        assert!(cache.serves(1));
        assert_eq!(cache.get_path(1, &path).unwrap(), Some(akey));
        assert_eq!(cache.blob_usage(), (1, 8));

        cache.retire(2);

        // Generation 1 no longer has the caches, and they hold nothing of it.
        assert!(!cache.serves(1));
        assert!(cache.serves(2));
        assert_eq!(cache.blob_generation(), 2);
        assert_eq!(cache.blob_usage(), (0, 0));
        assert_eq!(cache.get_path(1, &path).unwrap(), None);
        assert_eq!(cache.get_path(2, &path).unwrap(), None);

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
        let cache = PathCache::new();
        cache.put_blob(1, AKey::from(1), blob(8)).unwrap();

        // A snapshot of generation 3 inserts before any commit's retire reached here.
        cache.put_blob(3, AKey::from(2), blob(4)).unwrap();

        assert!(!cache.serves(2));
        assert_eq!(cache.blob_generation(), 3);
        assert_eq!(cache.blob_usage(), (1, 4));
    }

    #[test]
    fn a_snapshot_older_than_any_cache_is_turned_away_by_all() {
        let cache = PathCache::new();
        let path = APath::parse("a").unwrap();
        cache.put_path(1, path.clone(), AKey::from(1)).unwrap();

        // Another cache moved on: the path cache still holds generation 1, but no
        // longer serves it.
        cache.put_blob(2, AKey::from(2), blob(4)).unwrap();

        assert_eq!(cache.get_path(1, &path).unwrap(), None);
        cache.put_path(1, APath::parse("b").unwrap(), AKey::from(3)).unwrap();
        assert_eq!(cache.paths.lock().unwrap().len(), 1);
    }
}
