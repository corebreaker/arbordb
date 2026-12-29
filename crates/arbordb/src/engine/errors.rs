//! Conversions from the storage engine's error types into [`AdbError`].
//!
//! Kept in one place so the concrete engine (redb) never leaks into the public
//! API — every engine error surfaces as an opaque [`AdbError::Engine`],
//! but the one that a caller mends by itself: a transaction that keeps a compaction from running.

use redb::{CommitError, CompactionError, DatabaseError, SetDurabilityError, StorageError, TableError, TransactionError};

use crate::error::AdbError;

macro_rules! from_engine_error {
    ($($err:ty),+ $(,)?) => {
        $(
            impl From<$err> for AdbError {
                fn from(error: $err) -> Self {
                    AdbError::engine(error)
                }
            }
        )+
    };
}

from_engine_error!(
    DatabaseError,
    TransactionError,
    TableError,
    StorageError,
    CommitError,
    SetDurabilityError
);

impl From<CompactionError> for AdbError {
    fn from(error: CompactionError) -> Self {
        match error {
            CompactionError::TransactionInProgress => AdbError::TransactionInProgress,
            // A failure of the storage, or a savepoint, which ArborDb never makes.
            error => AdbError::engine(error),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::assert_matches;

    use crate::{error::AdbError, ArborDb};

    #[test]
    fn an_engine_failure_surfaces_as_an_opaque_engine_error() {
        let dir = tempfile::tempdir().unwrap();

        // No database file there: the engine's own error comes out wrapped.
        let opened = ArborDb::open(dir.path().join("missing.redb"));

        assert_matches!(opened.map(drop), Err(AdbError::Engine(_)));
    }
}
