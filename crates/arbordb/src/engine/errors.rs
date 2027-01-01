//! Conversions from the storage engine's error types into [`AdbError`].
//!
//! Kept in one place so the concrete engine (redb) never leaks into the public
//! API — every engine error surfaces as an opaque [`AdbError::Engine`],
//! but the one that a caller mends by itself: a transaction that keeps a compaction from running.
//!
//! They go through traits of the crate, never through `From`: an impl of it for [`AdbError`] is public
//! wherever it stands, so a program could turn an error of redb into an [`AdbError`],
//! and would no longer compile once ArborDb takes another version of redb.

use redb::{CommitError, CompactionError, DatabaseError, SetDurabilityError, StorageError, TableError, TransactionError};

use crate::error::{AdbError, AdbResult};

/// An error of the engine.
pub(super) trait EngineError {
    /// The error of ArborDb that tells of it.
    fn into_adb(self) -> AdbError;
}

/// What a call to the engine returns.
pub(crate) trait EngineResult<T> {
    /// What the call gave, or the error of ArborDb that tells of that of the engine: `table.get(key).engine()?`.
    fn engine(self) -> AdbResult<T>;
}

impl<T, E: EngineError> EngineResult<T> for Result<T, E> {
    // With `inline` alone, the compiler inlines it later, and copies once more each table that a call opens.
    #[inline(always)]
    fn engine(self) -> AdbResult<T> {
        match self {
            Ok(done) => Ok(done),
            Err(error) => Err(error.into_adb()),
        }
    }
}

macro_rules! opaque_engine_errors {
    ($($err:ty),+ $(,)?) => {
        $(
            impl EngineError for $err {
                fn into_adb(self) -> AdbError {
                    AdbError::engine(self)
                }
            }
        )+
    };
}

opaque_engine_errors!(
    DatabaseError,
    TransactionError,
    TableError,
    StorageError,
    CommitError,
    SetDurabilityError
);

impl EngineError for CompactionError {
    fn into_adb(self) -> AdbError {
        match self {
            CompactionError::TransactionInProgress => AdbError::TransactionInProgress,
            // A failure of the storage, or a savepoint, which ArborDb never makes.
            error => AdbError::engine(error),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::{
        assert_matches,
        io,
        sync::{
            atomic::{AtomicI64, Ordering},
            Arc,
        },
    };

    use redb::{backends::InMemoryBackend, BackendError, Database, ReadTransaction, ReadableDatabase, StorageBackend};

    use crate::{
        engine::{data_def, dir_entry, directories_of, INDEX_TABLE},
        error::{AdbError, AdbResult},
        index::{scan, IndexId},
        ArborDb,
    };

    /// How many rows each table of [`rows_read_with`] holds.
    const ROWS: usize = 100;

    /// What each of them holds: together, they take many pages.
    const PAYLOAD: [u8; 300] = [0; 300];

    /// A storage in memory that breaks down after so many reads.
    #[derive(Debug)]
    struct Breaking {
        /// The storage.
        memory: InMemoryBackend,
        /// How many reads it still answers, shared with the test.
        reads:  Arc<AtomicI64>,
    }

    impl StorageBackend for Breaking {
        fn len(&self) -> Result<u64, BackendError> {
            self.memory.len()
        }

        fn read(&self, offset: u64, out: &mut [u8]) -> Result<(), BackendError> {
            if self.reads.fetch_sub(1, Ordering::Relaxed) <= 0 {
                return Err(BackendError::Io(io::Error::other("broken down")));
            }

            self.memory.read(offset, out)
        }

        fn set_len(&self, len: u64) -> Result<(), BackendError> {
            self.memory.set_len(len)
        }

        fn sync_data(&self) -> Result<(), BackendError> {
            self.memory.sync_data()
        }

        fn write(&self, offset: u64, data: &[u8]) -> Result<(), BackendError> {
            self.memory.write(offset, data)
        }
    }

    /// What `walk` returns over a database of its own, whose storage breaks down after `reads` reads of the walk:
    /// its data table holds [`ROWS`] directories, and its index table as many rows of the index 1.
    fn rows_read_with(reads: i64, walk: fn(&ReadTransaction) -> AdbResult<usize>) -> AdbResult<usize> {
        let left = Arc::new(AtomicI64::new(i64::MAX));
        let storage = Breaking {
            memory: InMemoryBackend::new(),
            reads:  Arc::clone(&left),
        };

        // With no cache, each page is read from the storage.
        let db = Database::builder()
            .set_cache_size(0)
            .create_with_backend(storage)
            .unwrap();
        let txn = db.begin_write().unwrap();
        {
            let mut data = txn.open_table(data_def("t")).unwrap();
            let mut index = txn.open_table(INDEX_TABLE).unwrap();
            let entry = dir_entry(None, &PAYLOAD);
            for row in 0..ROWS {
                data.insert(row as u128, entry.as_slice()).unwrap();
                index
                    .insert(
                        [&1_u32.to_be_bytes()[..], &row.to_be_bytes()].concat().as_slice(),
                        &PAYLOAD[..],
                    )
                    .unwrap();
            }
        }
        txn.commit().unwrap();

        let txn = db.begin_read().unwrap();
        left.store(reads, Ordering::Relaxed);

        walk(&txn)
    }

    #[test]
    fn an_engine_failure_surfaces_as_an_opaque_engine_error() {
        let dir = tempfile::tempdir().unwrap();

        // No database file there: the engine's own error comes out wrapped.
        let opened = ArborDb::open(dir.path().join("missing.redb"));

        assert_matches!(opened.map(drop), Err(AdbError::Engine(_)));
    }

    #[test]
    fn a_walk_over_rows_never_takes_a_failure_of_the_engine_for_their_end() {
        let walks: [fn(&ReadTransaction) -> AdbResult<usize>; 2] = [
            |txn| Ok(directories_of(&txn.open_table(data_def("t")).unwrap())?.len()),
            |txn| {
                let mut seen = 0;
                scan::each_row(&txn.open_table(INDEX_TABLE).unwrap(), IndexId(1), |_, _| {
                    seen += 1;
                    Ok(())
                })?;

                Ok(seen)
            },
        ];

        for walk in walks {
            // Wherever the storage breaks down, the walk fails, until it has all the reads that it asks for.
            let mut failures = 0;
            for reads in 1.. {
                match rows_read_with(reads, walk) {
                    Ok(seen) => {
                        assert_eq!(seen, ROWS);
                        break;
                    }

                    Err(error) => {
                        assert_matches!(error, AdbError::Engine(_));
                        failures += 1;
                    }
                }
            }

            assert!(failures > 5, "{failures} failures: the rows take too few pages");
        }
    }
}
