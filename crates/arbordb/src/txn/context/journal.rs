//! [`Journal`] — what a mutation of an indexed table overwrote in its a-nodes, kept so that it can be taken back.
//!
//! A mutation of an indexed table writes straight to the engine, its transaction's write-back cache off:
//! each a-node it writes or removes goes through [`put_entry`](super::Context::put_entry)
//! or [`remove_entry`](super::Context::remove_entry).
//! While a journal is open, the first of these writes of each a-node records what the a-node held —
//! its entry, its inode, and whether it awaited its seal —, for [`undo`](super::Context::undo) to put it back.
//! `WriteTxn::reindex_around` opens one when a unique index may refuse the state the mutation leaves,
//! beside an [`IndexJournal`](crate::index::IndexJournal) of the index rows it changes,
//! so that a refused mutation leaves the transaction as it found it.

use crate::AKey;

use std::collections::HashMap;

/// What each a-node a mutation wrote or removed held before its first write,
/// kept so that the mutation can be taken back.
#[derive(Default)]
pub(in crate::txn) struct Journal {
    /// What each a-node the mutation wrote or removed held before its first write.
    nodes: HashMap<AKey, Held>,
}

/// What an a-node held before a mutation first wrote or removed it.
pub(super) struct Held {
    /// Its entry, or `None` for an a-node the mutation created.
    pub(super) entry:    Option<Vec<u8>>,
    /// Its raw inode, or `None` when it had none.
    #[cfg(feature = "entry-timestamps")]
    pub(super) inode:    Option<Vec<u8>>,
    /// Whether it awaited its seal, written straight to the engine earlier in the transaction.
    #[cfg(feature = "permissions")]
    pub(super) unsealed: bool,
}

impl Journal {
    /// Whether what a-node `akey` held before the mutation first wrote it is recorded already.
    pub(super) fn holds(&self, akey: AKey) -> bool {
        self.nodes.contains_key(&akey)
    }

    /// Records what a-node `akey` held before the mutation first wrote it.
    pub(super) fn hold(&mut self, akey: AKey, held: Held) {
        self.nodes.insert(akey, held);
    }

    /// What each a-node the mutation wrote or removed held before its first write, emptying the journal.
    pub(super) fn take(&mut self) -> HashMap<AKey, Held> {
        std::mem::take(&mut self.nodes)
    }
}
