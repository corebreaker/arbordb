//! [`TableReads`]: what a snapshot keeps of one table from a read to the next.

use std::sync::{Arc, OnceLock};

#[cfg(feature = "entry-timestamps")]
use std::{collections::HashMap, sync::Mutex};

#[cfg(feature = "permissions")]
use std::collections::HashSet;

use redb::ReadOnlyTable;

use crate::{engine::EntryBytes, tables::TableState};

#[cfg(feature = "entry-timestamps")]
use crate::{txn::lock::lock, AKey};

#[cfg(feature = "permissions")]
use crate::path::APath;

/// What a snapshot keeps of one table from a read to the next.
pub(in crate::txn) struct TableReads {
    /// The table, with the caches that its snapshots share.
    pub(super) table:      Arc<TableState>,
    /// The data table, opened **lazily** on the first read that actually misses the
    /// caches and memoised for the snapshot's lifetime — so a fully cache-served read
    /// opens nothing, while a scan of N entities still opens it at most once. The
    /// inner `None` means the table has never been written.
    pub(super) data_table: OnceLock<Option<ReadOnlyTable<u128, EntryBytes>>>,

    /// Access times recorded by content reads in this snapshot, keyed by a-node.
    /// Deposited into the database-wide log once the snapshot ends.
    #[cfg(feature = "entry-timestamps")]
    pub(super) access_log: Mutex<HashMap<AKey, i64>>,

    /// Per-snapshot, per-principal memo of enforced path resolutions. A protected
    /// read cannot use the shared, principal-agnostic path cache, so without this it
    /// re-walks the tree — one inode decode, ACL check and MAC verify per segment —
    /// on every read. It is sound because a read snapshot's data and ACLs are fixed
    /// and its principal never changes, so a path resolved (with its
    /// traversal authorized) once stays so for the snapshot's life.
    ///
    /// These per-snapshot memos (this map and the `access_ok`/`verified` sets below)
    /// are intentionally uncapped, unlike the shared, capacity-bounded
    /// [`PathCache`](crate::cache::PathCache) LRUs: a read transaction is a bounded-lifetime snapshot,
    /// so they grow only with the distinct paths and a-nodes it actually touches and are freed in full when it
    /// drops. A read handle is therefore not meant to be held open indefinitely while
    /// walking unboundedly many distinct paths; a workload that does should scope its
    /// reads into shorter snapshots.
    #[cfg(feature = "permissions")]
    pub(super) enforced_paths: Mutex<HashMap<APath, AKey>>,

    /// a-nodes the snapshot's principal has been granted `Access` on — so a
    /// repeated read of the same target skips the ACL re-check.
    #[cfg(feature = "permissions")]
    access_ok: Mutex<HashSet<AKey>>,

    /// a-nodes whose stored blob has been integrity-verified in this snapshot — so a
    /// repeated read skips recomputing the (keyed-MAC or signature) tag. Keyed by
    /// `AKey` alone is sound: within one snapshot a key names one immutable blob.
    #[cfg(feature = "permissions")]
    verified: Mutex<HashSet<AKey>>,
}

impl TableReads {
    /// What a snapshot that has read nothing of `table` yet keeps of it.
    pub(in crate::txn) fn new(table: Arc<TableState>) -> Self {
        Self {
            table,
            // Opened on first cache-missing access (see `SnapshotTable::data`), so a
            // fully cache-served read never touches the engine's table registry.
            data_table: OnceLock::new(),
            #[cfg(feature = "entry-timestamps")]
            access_log: Mutex::new(HashMap::new()),
            #[cfg(feature = "permissions")]
            enforced_paths: Mutex::new(HashMap::new()),
            #[cfg(feature = "permissions")]
            access_ok: Mutex::new(HashSet::new()),
            #[cfg(feature = "permissions")]
            verified: Mutex::new(HashSet::new()),
        }
    }

    /// The identifier of the table.
    pub(in crate::txn) fn table_id(&self) -> &str {
        self.table.id()
    }

    /// Whether a read opened the data table.
    #[cfg(test)]
    pub(in crate::txn) fn has_opened(&self) -> bool {
        self.data_table.get().is_some()
    }

    /// Whether a-node `akey` has already been `Access`-authorized for the snapshot's principal
    /// (see [`access_ok`](Self::access_ok)).
    #[cfg(feature = "permissions")]
    #[inline]
    pub(super) fn access_memoed(&self, akey: AKey) -> bool {
        lock(&self.access_ok).contains(&akey)
    }

    /// Records that the snapshot's principal holds `Access` on `akey`.
    #[cfg(feature = "permissions")]
    pub(super) fn memo_access(&self, akey: AKey) {
        lock(&self.access_ok).insert(akey);
    }

    /// Whether a-node `akey`'s blob has already been integrity-verified in this
    /// snapshot (see [`verified`](Self::verified)).
    #[cfg(feature = "permissions")]
    #[inline]
    pub(super) fn verify_memoed(&self, akey: AKey) -> bool {
        lock(&self.verified).contains(&akey)
    }

    /// Records that `akey`'s blob has been integrity-verified for this snapshot.
    #[cfg(feature = "permissions")]
    pub(super) fn memo_verified(&self, akey: AKey) {
        lock(&self.verified).insert(akey);
    }

    /// Takes the access times recorded so far out, for the snapshot to deposit them as it ends.
    #[cfg(feature = "entry-timestamps")]
    pub(super) fn take_accesses(&self) -> HashMap<AKey, i64> {
        std::mem::take(&mut *lock(&self.access_log))
    }
}
