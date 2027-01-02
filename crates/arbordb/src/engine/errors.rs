//! Conversions from the storage engine's error types into [`AdbError`].
//!
//! Kept in one place so the concrete engine (redb) never leaks into the public API.
//! Each failure on which an application can act has a variant of its own, so that it names no error of redb:
//! a database already open, an access that the system failed, a file to repair or to open again, a damage.
//! Any other surfaces as an opaque [`AdbError::Engine`].
//!
//! They go through traits of the crate, never through `From`: an impl of it for [`AdbError`] is public
//! wherever it stands, so a program could turn an error of redb into an [`AdbError`],
//! and would no longer compile once ArborDb takes another version of redb.

use std::io::{self, ErrorKind};

use redb::{CommitError, CompactionError, DatabaseError, SetDurabilityError, StorageError, TableError, TransactionError};

use crate::error::{AdbError, AdbResult};

/// How the engine begins what it tells of a file in a later version of its format than those that it reads.
const LATER_FORMAT: &str = "Expected file format version";

/// What the engine asks for once a commit has failed, or panicked, and left its own state unfit for another one.
const OPEN_AGAIN: &str = "reopen the database";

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

impl EngineError for StorageError {
    #[cold]
    fn into_adb(self) -> AdbError {
        match self {
            StorageError::Io(error) => of_an_access(error),
            StorageError::Corrupted(what) => of_a_damage(what),
            // Nothing takes either of them back: a failed access, or a panic while the engine held one of its locks.
            StorageError::PreviousIo | StorageError::LockPoisoned(_) => AdbError::ReopenRequired,
            error => AdbError::engine(error),
        }
    }
}

impl EngineError for DatabaseError {
    #[cold]
    fn into_adb(self) -> AdbError {
        match self {
            // By the second one, the other program locks the file in the way of another version of the engine.
            DatabaseError::DatabaseAlreadyOpen | DatabaseError::LockProtocolMismatch => AdbError::AlreadyOpen,
            // ArborDb aborts no repair: only a read-only open, which cannot make it, fails so.
            DatabaseError::RepairAborted => AdbError::RepairRequired,
            DatabaseError::UpgradeRequired(version) => AdbError::SchemaMismatch(format!(
                "the file is in version {version} of the format of the storage engine, which this build does not read"
            )),
            DatabaseError::Storage(error) => error.into_adb(),
            error => AdbError::engine(error),
        }
    }
}

impl EngineError for CompactionError {
    #[cold]
    fn into_adb(self) -> AdbError {
        match self {
            CompactionError::TransactionInProgress => AdbError::TransactionInProgress,
            CompactionError::Storage(error) => error.into_adb(),
            // A savepoint, which ArborDb never makes.
            error => AdbError::engine(error),
        }
    }
}

impl EngineError for SetDurabilityError {
    #[cold]
    fn into_adb(self) -> AdbError {
        AdbError::engine(self)
    }
}

/// Implements [`EngineError`] for errors that hold one of the storage, which alone tells an application what to do.
macro_rules! errors_of_the_storage {
    ($($error:ident),+ $(,)?) => {
        $(
            impl EngineError for $error {
                #[cold]
                fn into_adb(self) -> AdbError {
                    match self {
                        $error::Storage(error) => error.into_adb(),
                        error => AdbError::engine(error),
                    }
                }
            }
        )+
    };
}

errors_of_the_storage!(CommitError, TableError, TransactionError);

/// The error of ArborDb for an access to the file that failed by `error`.
fn of_an_access(error: io::Error) -> AdbError {
    match error.kind() {
        // The system gives neither of these two kinds. The engine does, where the file is empty,
        // or does not begin as a database, and where it ends before what the engine reads there.
        ErrorKind::InvalidData => AdbError::NotADatabase,
        ErrorKind::UnexpectedEof => AdbError::Corrupt(String::from("the file ends before a page that it should hold")),
        _ => AdbError::Io(error),
    }
}

/// The error of ArborDb for `what` the engine tells of a damage.
///
/// Two of these texts tell of none, and nothing but the text sets them apart.
/// Told as a damage, either would have an application restore a backup over a sound database.
fn of_a_damage(what: String) -> AdbError {
    if what.starts_with(LATER_FORMAT) {
        AdbError::SchemaMismatch(what)
    } else if what.contains(OPEN_AGAIN) {
        AdbError::ReopenRequired
    } else {
        AdbError::Corrupt(what)
    }
}

#[cfg(test)]
mod tests {
    use std::{
        assert_matches,
        panic::{self, AssertUnwindSafe, Location},
        sync::{
            atomic::{AtomicBool, AtomicI64, Ordering},
            Arc,
        },
    };

    use redb::{backends::InMemoryBackend, BackendError, Database, ReadTransaction, ReadableDatabase, StorageBackend};

    use super::*;
    use crate::{
        engine::{data_def, dir_entry, directories_of, INDEX_TABLE},
        index::{scan, IndexId},
    };

    /// How many rows each table of [`rows_read_with`] holds.
    const ROWS: usize = 100;

    /// What each of them holds: together, they take many pages.
    const PAYLOAD: [u8; 300] = [0; 300];

    /// A storage in memory that breaks down when the test asks for it.
    #[derive(Debug)]
    struct Breaking {
        /// The storage.
        memory: InMemoryBackend,
        /// How many reads it still answers, before each one fails: shared with the test.
        reads:  Arc<AtomicI64>,
        /// Whether a sync panics: shared with the test.
        panics: Arc<AtomicBool>,
    }

    impl Breaking {
        /// A storage that does not break down yet.
        fn new() -> Self {
            Self {
                memory: InMemoryBackend::new(),
                reads:  Arc::new(AtomicI64::new(i64::MAX)),
                panics: Arc::default(),
            }
        }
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
            assert!(!self.panics.load(Ordering::Relaxed), "broken down");

            self.memory.sync_data()
        }

        fn write(&self, offset: u64, data: &[u8]) -> Result<(), BackendError> {
            self.memory.write(offset, data)
        }
    }

    /// What `walk` returns over a database of its own, whose storage breaks down after `reads` reads of the walk:
    /// its data table holds [`ROWS`] directories, and its index table as many rows of the index 1.
    fn rows_read_with(reads: i64, walk: fn(&ReadTransaction) -> AdbResult<usize>) -> AdbResult<usize> {
        let storage = Breaking::new();
        let left = Arc::clone(&storage.reads);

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
    fn a_failure_of_the_storage_is_told_alike_whatever_the_call_that_it_fails() {
        // Each kind of call fails by an error of its own, which holds that of the storage.
        let told_by: [fn(StorageError) -> AdbError; 6] = [
            |error| error.into_adb(),
            |error| CommitError::Storage(error).into_adb(),
            |error| CompactionError::Storage(error).into_adb(),
            |error| DatabaseError::Storage(error).into_adb(),
            |error| TableError::Storage(error).into_adb(),
            |error| TransactionError::Storage(error).into_adb(),
        ];

        for told in told_by {
            let of_kind = |kind: ErrorKind| told(StorageError::Io(io::Error::from(kind)));
            for kind in [
                ErrorKind::NotFound,
                ErrorKind::PermissionDenied,
                ErrorKind::StorageFull,
                ErrorKind::Other,
            ] {
                assert_matches!(of_kind(kind), AdbError::Io(error) if error.kind() == kind, "{kind}");
            }

            // The engine makes these two itself, for a file that is at fault, and not the system.
            assert_matches!(of_kind(ErrorKind::InvalidData), AdbError::NotADatabase);
            assert_matches!(of_kind(ErrorKind::UnexpectedEof), AdbError::Corrupt(_));

            let damage = told(StorageError::Corrupted(String::from("a page")));
            assert_matches!(damage, AdbError::Corrupt(what) if what == "a page");

            for stopped in [StorageError::PreviousIo, StorageError::LockPoisoned(Location::caller())] {
                assert_matches!(told(stopped), AdbError::ReopenRequired);
            }

            assert_matches!(told(StorageError::ValueTooLarge(usize::MAX)), AdbError::Engine(_));
        }
    }

    #[test]
    fn an_open_that_the_engine_refuses_tells_why() {
        // The second one tells that the other program has another version of the engine.
        for open in [DatabaseError::DatabaseAlreadyOpen, DatabaseError::LockProtocolMismatch] {
            assert_matches!(open.into_adb(), AdbError::AlreadyOpen);
        }

        assert_matches!(DatabaseError::RepairAborted.into_adb(), AdbError::RepairRequired);
        assert_matches!(
            DatabaseError::UpgradeRequired(2).into_adb(),
            AdbError::SchemaMismatch(what) if what.contains("version 2")
        );
    }

    #[test]
    fn an_error_on_which_no_application_can_act_stays_opaque() {
        let opaque = [
            CommitError::TransactionPoisoned.into_adb(),
            CompactionError::EphemeralSavepointExists.into_adb(),
            DatabaseError::TransactionInProgress.into_adb(),
            SetDurabilityError::PersistentSavepointModified.into_adb(),
            StorageError::DatabaseClosed.into_adb(),
            TableError::TableDoesNotExist(String::from("t")).into_adb(),
            TransactionError::WouldBlock.into_adb(),
        ];

        for error in opaque {
            assert_matches!(&error, AdbError::Engine(_));
            assert!(error.to_string().starts_with("storage engine error: "), "{error}");
        }
    }

    #[test]
    fn a_commit_that_panics_asks_for_the_database_to_be_opened_again_and_tells_of_no_damage() {
        let storage = Breaking::new();
        let panics = Arc::clone(&storage.panics);
        let db = Database::builder().create_with_backend(storage).unwrap();

        let txn = db.begin_write().unwrap();
        txn.open_table(data_def("t")).unwrap().insert(1, &PAYLOAD[..]).unwrap();

        panics.store(true, Ordering::Relaxed);
        assert!(panic::catch_unwind(AssertUnwindSafe(|| txn.commit())).is_err());
        panics.store(false, Ordering::Relaxed);

        // The engine tells so that it lost its own state, and only its text sets this error apart from a damaged page.
        let refused = db.begin_write().map(drop);
        assert_matches!(&refused, Err(TransactionError::Storage(StorageError::Corrupted(_))));
        assert_matches!(refused.engine(), Err(AdbError::ReopenRequired));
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
                        assert_matches!(error, AdbError::Io(_));
                        failures += 1;
                    }
                }
            }

            assert!(failures > 5, "{failures} failures: the rows take too few pages");
        }
    }
}
