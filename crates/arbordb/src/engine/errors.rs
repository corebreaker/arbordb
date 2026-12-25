//! Conversions from the storage engine's error types into [`AdbError`].
//!
//! Kept in one place so the concrete engine (redb) never leaks into the public
//! API — every engine error surfaces as an opaque [`AdbError::Engine`].

use crate::error::AdbError;
use redb::{CommitError, DatabaseError, SetDurabilityError, StorageError, TableError, TransactionError};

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

#[cfg(test)]
mod tests {
    use crate::{error::AdbError, ArborDb};

    use std::assert_matches;

    #[test]
    fn an_engine_failure_surfaces_as_an_opaque_engine_error() {
        let dir = tempfile::tempdir().unwrap();

        // No database file there: the engine's own error comes out wrapped.
        let opened = ArborDb::open(dir.path().join("missing.redb"));

        assert_matches!(opened.map(drop), Err(AdbError::Engine(_)));
    }
}
