//! [`EngineDb`]: the engine's database behind a handle,
//! opened to be written, or read-only where the system refuses to let this process write its file.

use std::{fs::File, io::ErrorKind, path::Path};

use redb::{
    backends::InMemoryBackend,
    CompactionMode,
    Database,
    DatabaseError,
    ReadOnlyDatabase,
    ReadTransaction,
    ReadableDatabase,
    StorageError,
    TransactionError,
    WriteTransaction,
};

use super::errors::{EngineError, EngineResult};
use crate::error::{AdbError, AdbResult};

/// The message with which a database opened read-only refuses every write.
const READ_ONLY: &str = "the database is open read-only";

/// The engine's database behind an [`ArborDb`](crate::ArborDb), and every handle that shares it:
/// one this process may write, or a file it opened read-only, since the system refuses to let it write the file.
///
/// A database opened read-only begins read transactions, and refuses every write transaction,
/// whatever principal a handle acts as ([`begin_write`](Self::begin_write)): it guards every write,
/// behind the calls that refuse a read-only handle before anything else, even where they would change nothing
/// ([`DbInner::require_writable`](crate::db::DbInner::require_writable)).
pub(crate) enum EngineDb {
    /// A database this process may write: a file opened to be read and written, or one kept in memory.
    Writable {
        /// The engine's database.
        db:   Database,
        /// The same file, opened once more to tell its length, which the engine does not:
        /// none for a database kept in memory.
        ///
        /// On Linux, macOS and Windows, the lock of the engine belongs to its own handle on the file:
        /// the close of this one leaves it in place.
        file: Option<File>,
    },

    /// A database file opened read-only, under a lock that it shares with every other reader of the file:
    /// the system refuses to let this process write it.
    ReadOnly(ReadOnlyDatabase),
}

impl EngineDb {
    /// Creates a database file at `path`, or opens the database already there, to be read and written.
    pub(crate) fn create(path: &Path) -> AdbResult<Self> {
        Self::in_file(Database::create(path).engine()?, path)
    }

    /// Opens the database file at `path`: to be read and written, where this process may write the file,
    /// and read-only where the system refuses to let it, on a file it may not write, or a read-only mount or medium.
    /// Any other failure of the engine fails the open, such as a file that another handle holds open.
    pub(crate) fn open(path: &Path) -> AdbResult<Self> {
        match Database::open(path) {
            Ok(db) => Self::in_file(db, path),
            Err(error) if is_write_refused(&error) => Ok(Self::ReadOnly(ReadOnlyDatabase::open(path).engine()?)),
            Err(error) => Err(error.into_adb()),
        }
    }

    /// Creates a database kept entirely in memory.
    pub(crate) fn create_in_memory() -> AdbResult<Self> {
        let db = Database::builder()
            .create_with_backend(InMemoryBackend::new())
            .engine()?;

        Ok(Self::Writable {
            db,
            file: None,
        })
    }

    /// The database `db`, which the engine has just opened, to be read and written, in the file at `path`.
    fn in_file(db: Database, path: &Path) -> AdbResult<Self> {
        let file = File::open(path).map_err(AdbError::engine)?;

        Ok(Self::Writable {
            db,
            file: Some(file),
        })
    }

    /// Whether the database is opened read-only, so that it refuses every write transaction.
    pub(crate) fn is_read_only(&self) -> bool {
        matches!(self, Self::ReadOnly(_))
    }

    /// The refusal of a write on a database opened read-only: [`PermissionDenied`](AdbError::PermissionDenied).
    pub(crate) fn read_only_refusal() -> AdbError {
        AdbError::PermissionDenied(String::from(READ_ONLY))
    }

    /// Begins a read transaction: a consistent snapshot of the database.
    ///
    /// The caller converts its error: converted here, each snapshot would be copied once more.
    pub(crate) fn begin_read(&self) -> Result<ReadTransaction, TransactionError> {
        match self {
            Self::Writable {
                db,
                ..
            } => db.begin_read(),
            Self::ReadOnly(db) => db.begin_read(),
        }
    }

    /// Begins a write transaction, serialized against other writers:
    /// fails with [`PermissionDenied`](AdbError::PermissionDenied), and begins none, on a database opened read-only.
    pub(crate) fn begin_write(&self) -> AdbResult<WriteTransaction> {
        match self {
            Self::Writable {
                db,
                ..
            } => db.begin_write().engine(),
            Self::ReadOnly(_) => Err(Self::read_only_refusal()),
        }
    }

    /// Compacts the database as far as the engine can, and returns whether its file is shorter than before:
    /// never so for a database kept in memory, which has none.
    ///
    /// The length of the file tells it, since the answer of the engine does not:
    /// whether it moved any page, which may free nothing, where it may also cut the free end of the file,
    /// and move none.
    ///
    /// It fails with [`TransactionInProgress`](AdbError::TransactionInProgress), and changes nothing,
    /// while a transaction lives, and with [`PermissionDenied`](AdbError::PermissionDenied)
    /// on a database opened read-only.
    pub(crate) fn compact(&mut self) -> AdbResult<bool> {
        let Self::Writable {
            db,
            file,
        } = self
        else {
            return Err(Self::read_only_refusal());
        };

        let before = length(file.as_ref())?;
        db.compact(CompactionMode::Maximum).engine()?;

        Ok(length(file.as_ref())? < before)
    }
}

/// The length of the file of a database, or 0 for a database kept in memory, which has none.
fn length(file: Option<&File>) -> AdbResult<u64> {
    let Some(file) = file else {
        return Ok(0);
    };

    Ok(file.metadata().map_err(AdbError::engine)?.len())
}

/// Whether `error` is the refusal of the system to let this process write a database file:
/// a file it may not write, or one on a read-only mount or medium.
fn is_write_refused(error: &DatabaseError) -> bool {
    let DatabaseError::Storage(StorageError::Io(error)) = error else {
        return false;
    };

    matches!(
        error.kind(),
        ErrorKind::PermissionDenied | ErrorKind::ReadOnlyFilesystem
    )
}

#[cfg(test)]
mod tests {
    use std::{assert_matches, io, path::PathBuf};

    use super::*;

    /// A database file in a throwaway directory, created, then closed.
    fn closed_db() -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("db.redb");
        drop(EngineDb::create(&path).unwrap());

        (dir, path)
    }

    #[test]
    fn only_a_refusal_to_write_the_file_opens_it_read_only() {
        let failure = |kind: ErrorKind| DatabaseError::from(io::Error::from(kind));

        // The system refuses the write: a file the process may not write, or a read-only mount or medium.
        assert!(is_write_refused(&failure(ErrorKind::PermissionDenied)));
        assert!(is_write_refused(&failure(ErrorKind::ReadOnlyFilesystem)));

        // Any other failure fails the open: a missing file, or one that another handle holds open.
        assert!(!is_write_refused(&failure(ErrorKind::NotFound)));
        assert!(!is_write_refused(&DatabaseError::DatabaseAlreadyOpen));
    }

    #[test]
    fn a_file_that_another_handle_holds_open_fails_to_open() {
        let (_dir, path) = closed_db();
        let held = EngineDb::open(&path).unwrap();
        assert!(!held.is_read_only());

        // The engine locks the file it opens, for its own handle: the close of another one leaves the lock in place.
        drop(File::open(&path).unwrap());

        // A second open fails, rather than fall back to a read-only one.
        assert_matches!(EngineDb::open(&path).map(drop), Err(AdbError::Engine(_)));
    }

    #[test]
    fn a_database_opened_read_only_reads_and_refuses_every_write() {
        let (_dir, path) = closed_db();

        // As `open` opens it where the system refuses to let the process write the file.
        let mut db = EngineDb::ReadOnly(ReadOnlyDatabase::open(&path).unwrap());
        assert!(db.is_read_only());
        assert!(db.begin_read().is_ok());

        let refusals = [
            ("begin_write", db.begin_write().map(drop)),
            ("compact", db.compact().map(drop)),
        ];

        for (call, refused) in refusals {
            assert_matches!(refused, Err(AdbError::PermissionDenied(message)) if message == READ_ONLY, "{call}");
        }
    }

    #[test]
    fn a_database_opened_to_be_written_begins_write_transactions() {
        let db = EngineDb::create_in_memory().unwrap();

        assert!(!db.is_read_only());
        assert!(db.begin_write().is_ok());
    }
}
