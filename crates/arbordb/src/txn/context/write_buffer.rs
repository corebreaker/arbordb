//! A per-write-transaction write-back cache of dirty a-node entries — directory
//! child-maps and edited file values alike — flushed (and, under `permissions`,
//! sealed) once at commit.
//!
//! **Directories.** Linking a child into a directory rewrites that directory's whole
//! blob, so a plain loop of `store` under one parent rewrites (and re-encodes) it once
//! per child — O(N²). With buffering on, a directory mutated in the transaction keeps
//! its child-map here, decoded and mutated **in place**; its blob is encoded and
//! written to the engine just once, at commit — O(N).
//!
//! **Files.** Editing a file's value re-encodes and rewrites (and, under `permissions`,
//! re-signs with an ~10µs Ed25519 signature) its whole blob, so a burst of edits to
//! one value in a transaction would pay that once per edit. With buffering on, an
//! edited file's entry bytes are kept here, and written (and signed) just once, at
//! commit. Only *edits* buffer — a `store` writes through, so a new file's ACL lands
//! at once and its blob is never held here (nothing here needs an eager ACL).
//!
//! **Seals.** Under `permissions`, every a-node an authenticated user writes is sealed,
//! with a keyed MAC and an Ed25519 signature that both bind its entry and its ACL, in about 12 µs.
//! An a-node written straight to the engine — a `store`, a copied file, any write on an indexed database —
//! has its inode stamped at once, its ACL included, but its tags wait: it is recorded here as *unsealed*.
//! The commit seals every unsealed a-node after the buffered entries, in batches, across threads under `parallel`;
//! an a-node written several times is sealed once, over its final entry and ACL, and a removed one leaves the set.
//! The set holds keys alone, and is kept whether or not buffering is on.
//!
//! A buffered entry is authoritative and trusted: every read within the transaction consults it before the engine,
//! and it needs no integrity re-check (it is the transaction's own state; it is sealed only at the commit-time flush).
//! An unsealed a-node is trusted the same way: the entry the engine holds for it is the transaction's own write.
//! A buffered file's bytes are shared, never changed in place — an edit replaces them whole —
//! so a read takes them without copying them.
//!
//! Buffering is enabled only for an **index-free** database, so index maintenance —
//! which reads the engine directly — always sees the current structure.
//!
//! Lock-free `dirty` flags let a read skip the mutex entirely until something is
//! actually buffered, so a transaction that neither grows a directory nor re-edits a
//! file (a fresh bulk load, a single overwrite) pays nothing for the cache.

use crate::AKey;
use smol_str::SmolStr;
use std::{
    collections::{BTreeMap, HashMap},
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        Arc,
        Mutex,
    },
};

#[cfg(feature = "permissions")]
use std::collections::HashSet;

/// The children of a single directory, buffered for in-place mutation. A short child
/// name (the common case) is stored inline by [`SmolStr`], so seeding and mutating a
/// buffered directory allocates nothing per name.
type Children = BTreeMap<SmolStr, AKey>;

/// A file's entry bytes (tag + value blob), buffered as its edited state and shared with the reads that take them:
/// an edit replaces them whole, never changes them in place.
type FileEntry = Arc<Vec<u8>>;

/// The dirty a-node entries buffered so far in one write transaction,
/// the a-nodes awaiting their seal under `permissions`, and the flags that gate access to them.
/// A [`Mutex`] (not a `RefCell`) keeps the enclosing write transaction — and a mutable accessor borrowing it — `Sync`;
/// it is only ever locked single-threaded.
/// Its [`Default`] holds nothing and does not buffer (see [`new`](Self::new)).
#[derive(Default)]
pub(in crate::txn) struct WriteBuffer {
    /// Whether writes buffer here at all. Off for an indexed database (its index
    /// maintenance reads the engine directly, so writes must land there).
    buffering:      AtomicBool,
    /// Whether any directory is currently buffered — the cheap gate a directory read
    /// checks before the mutex.
    dirs_dirty:     AtomicBool,
    /// The buffered directory child-maps, keyed by a-node.
    dirs:           Mutex<HashMap<AKey, Children>>,
    /// Whether any file is currently buffered — the cheap gate a file read checks
    /// before the mutex.
    files_dirty:    AtomicBool,
    /// The buffered file entry blobs (tag + value blob), keyed by a-node, each shared with the reads that take it.
    files:          Mutex<HashMap<AKey, FileEntry>>,
    /// Whether any a-node awaits its seal — the cheap gate a read checks before the mutex.
    #[cfg(feature = "permissions")]
    unsealed_dirty: AtomicBool,
    /// The a-nodes written straight to the engine, their inodes stamped,
    /// whose integrity tags wait for the commit, which seals them in batches.
    #[cfg(feature = "permissions")]
    unsealed:       Mutex<HashSet<AKey>>,
    /// A monotonic count of the changes that can change what a path resolves to:
    /// every `name → child` relink (a child link or unlink), which can repoint a path to another a-node,
    /// and, under `permissions`, every ACL change, which can deny the traversal of a directory on it.
    /// A mutable cursor captures it when opened and its resolved-key hint is trusted only while the count is
    /// unchanged, so an interleaved `mv`/`rm`/`store` that could repoint the cursor's path, or `set_acl` that could
    /// close it, invalidates the hint rather than silently reading or patching a relinked a-node
    /// (see `WriteTxn::load_value_at` and `resolve_target`).
    resolution:     AtomicU64,
}

impl WriteBuffer {
    /// A fresh buffer, holding nothing and counting no change of a resolution.
    /// With `buffering` off the writers bypass it (writes go direct).
    pub(in crate::txn) fn new(buffering: bool) -> Self {
        Self {
            buffering: AtomicBool::new(buffering),
            ..Self::default()
        }
    }

    /// Whether writes should buffer here rather than hit the engine.
    pub(in crate::txn) fn active(&self) -> bool {
        self.buffering.load(Ordering::Relaxed)
    }

    // -- Directories ---------------------------------------------------------

    /// Whether any directory is buffered — the cheap gate a directory read checks
    /// before the mutex.
    pub(in crate::txn) fn dirty(&self) -> bool {
        self.dirs_dirty.load(Ordering::Relaxed)
    }

    /// Locks the directory buffer (recovering it through a — single-threaded, so
    /// unreachable — poison rather than wedging the write) and reads it through `f`.
    /// Callers gate this on [`dirty`](Self::dirty), so it is not taken until a
    /// directory is buffered.
    pub(in crate::txn) fn read<R>(&self, f: impl FnOnce(&HashMap<AKey, Children>) -> R) -> R {
        f(&self.dirs.lock().unwrap_or_else(|poisoned| poisoned.into_inner()))
    }

    /// Locks the directory buffer, mutates it through `f`, and marks it dirty.
    pub(in crate::txn) fn write<R>(&self, f: impl FnOnce(&mut HashMap<AKey, Children>) -> R) -> R {
        let result = f(&mut self.dirs.lock().unwrap_or_else(|poisoned| poisoned.into_inner()));
        self.dirs_dirty.store(true, Ordering::Relaxed);

        result
    }

    // -- Files ---------------------------------------------------------------

    /// Whether any file is buffered — the cheap gate a file read checks before the
    /// mutex.
    pub(in crate::txn) fn files_dirty(&self) -> bool {
        self.files_dirty.load(Ordering::Relaxed)
    }

    /// The buffered entry bytes for file `akey`, if it has been edited in this transaction —
    /// shared, so the lock is not held across the caller's use and nothing is copied.
    /// A later edit replaces the buffered bytes rather than changing them, so the caller keeps the state it read;
    /// one that edits them takes its own copy first.
    pub(in crate::txn) fn file_get(&self, akey: AKey) -> Option<FileEntry> {
        if !self.files_dirty() {
            return None;
        }

        self.files
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .get(&akey)
            .cloned()
    }

    /// Whether file `akey` is currently buffered — the cheap presence check the
    /// (permissions-only) verify skip needs, without cloning the bytes.
    #[cfg(feature = "permissions")]
    pub(in crate::txn) fn file_contains(&self, akey: AKey) -> bool {
        self.files_dirty()
            && self
                .files
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .contains_key(&akey)
    }

    /// Buffers `entry` as file `akey`'s current bytes, to be written (and sealed) once
    /// at commit.
    pub(in crate::txn) fn file_put(&self, akey: AKey, entry: Vec<u8>) {
        self.files
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .insert(akey, Arc::new(entry));

        self.files_dirty.store(true, Ordering::Relaxed);
    }

    /// Drops file `akey` from the buffer — a direct engine write of it supersedes any
    /// buffered edit. Lock-free, and a no-op, when no file is buffered (the common
    /// case: a fresh bulk load never buffers a file), so a write-through pays nothing.
    pub(in crate::txn) fn file_forget(&self, akey: AKey) {
        if self.files_dirty() {
            self.files
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .remove(&akey);
        }
    }

    // -- Seals ---------------------------------------------------------------

    /// Whether any a-node awaits its seal — the cheap gate a read checks before the mutex,
    /// and the commit before it seals. Always `false` without `permissions`, which seals nothing.
    pub(in crate::txn) fn unsealed_dirty(&self) -> bool {
        #[cfg(feature = "permissions")]
        {
            self.unsealed_dirty.load(Ordering::Relaxed)
        }

        #[cfg(not(feature = "permissions"))]
        {
            false
        }
    }

    /// Whether a-node `akey` was written straight to the engine in this transaction and awaits its seal:
    /// the entry the engine holds for it is then the transaction's own, trusted without a check.
    #[cfg(feature = "permissions")]
    pub(in crate::txn) fn unsealed_contains(&self, akey: AKey) -> bool {
        self.unsealed_dirty()
            && self
                .unsealed
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .contains(&akey)
    }

    /// Records that a-node `akey` was just written straight to the engine, its inode stamped,
    /// so that the commit seals it.
    #[cfg(feature = "permissions")]
    pub(in crate::txn) fn unsealed_put(&self, akey: AKey) {
        self.unsealed
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .insert(akey);

        self.unsealed_dirty.store(true, Ordering::Relaxed);
    }

    /// Drops a-node `akey` from those awaiting their seal:
    /// it was removed, or the flush of its buffered edit has just sealed it.
    /// Lock-free, and a no-op, when none awaits a seal.
    #[cfg(feature = "permissions")]
    pub(in crate::txn) fn unsealed_forget(&self, akey: AKey) {
        if self.unsealed_dirty() {
            self.unsealed
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .remove(&akey);
        }
    }

    /// Takes out every a-node awaiting its seal, clearing the dirty flag — the commit's seal.
    /// They come in key order, the order in which the engine stores both their entries and their inodes.
    #[cfg(feature = "permissions")]
    pub(in crate::txn) fn take_unsealed(&self) -> Vec<AKey> {
        self.unsealed_dirty.store(false, Ordering::Relaxed);

        let unsealed = std::mem::take(&mut *self.unsealed.lock().unwrap_or_else(|poisoned| poisoned.into_inner()));
        let mut akeys: Vec<AKey> = unsealed.into_iter().collect();
        akeys.sort_unstable();

        akeys
    }

    // -- Resolution epoch ----------------------------------------------------

    /// The current resolution epoch: the count of the changes that can change what a path resolves to.
    /// A mutable cursor captures it at `fetch_mut`, and its resolved-key hint is trusted only while the count is
    /// unchanged (see `WriteTxn::load_value_at` and `resolve_target`).
    pub(in crate::txn) fn resolution_epoch(&self) -> u64 {
        self.resolution.load(Ordering::Relaxed)
    }

    /// Records a change that can change what a path resolves to — a `name → child` relink, or an ACL change —
    /// so any cursor hint captured before it is no longer trusted.
    pub(in crate::txn) fn bump_resolution(&self) {
        self.resolution.fetch_add(1, Ordering::Relaxed);
    }

    // -- Shared --------------------------------------------------------------

    /// Drops `akey` from the buffer (its a-node was removed), so it is neither flushed nor sealed:
    /// lock-free, and a no-op, when nothing of its kind is buffered.
    pub(in crate::txn) fn forget(&self, akey: AKey) {
        if self.dirty() {
            self.dirs
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .remove(&akey);
        }

        if self.files_dirty() {
            self.files
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .remove(&akey);
        }

        #[cfg(feature = "permissions")]
        self.unsealed_forget(akey);
    }

    /// Takes every buffered directory and file out, clearing the dirty flags — the
    /// commit-time flush.
    pub(in crate::txn) fn take(&self) -> (HashMap<AKey, Children>, HashMap<AKey, FileEntry>) {
        self.dirs_dirty.store(false, Ordering::Relaxed);
        self.files_dirty.store(false, Ordering::Relaxed);

        let dirs = std::mem::take(&mut *self.dirs.lock().unwrap_or_else(|poisoned| poisoned.into_inner()));
        let files = std::mem::take(&mut *self.files.lock().unwrap_or_else(|poisoned| poisoned.into_inner()));

        (dirs, files)
    }

    /// Takes every buffered entry **and turns buffering off** for the rest of the
    /// transaction. Used the moment a mutation needs the engine to reflect the current
    /// structure — index maintenance reads the engine directly — so no later write
    /// hides an entry in the buffer where that maintenance would miss it.
    pub(in crate::txn) fn take_and_disable(&self) -> (HashMap<AKey, Children>, HashMap<AKey, FileEntry>) {
        self.buffering.store(false, Ordering::Relaxed);

        self.take()
    }
}
