//! [`Snapshot`] — a read snapshot, with the version of the database that it reads.

use redb::ReadTransaction;

/// A read snapshot, with the version of the database that it reads, captured with it
/// atomically against a commit (see [`DbInner::begin_read`](super::DbInner::begin_read)).
pub(crate) struct Snapshot {
    /// The engine's read transaction.
    pub(crate) txn:        ReadTransaction,
    /// The generation of the version it reads, which tags each cache lookup of a read.
    pub(crate) generation: u64,
    /// The epoch of the principals of the version it reads, at which the principal of a handle acts on it.
    #[cfg(feature = "permissions")]
    pub(crate) principals: u64,
}
