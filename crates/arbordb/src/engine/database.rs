//! [`EngineDb`]: the engine's database behind a handle,
//! opened to be written, or read-only where the system refuses to let this process write its file.

use crate::error::{AdbError, AdbResult};

use redb::{
    backends::InMemoryBackend,
    Database,
    DatabaseError,
    ReadOnlyDatabase,
    ReadTransaction,
    ReadableDatabase,
    StorageError,
    TransactionError,
    WriteTransaction,
};
use std::{io::ErrorKind, path::Path};

/// The message with which a database opened read-only refuses a write transaction.
const READ_ONLY: &str = "the database is open read-only";

/// The engine's database behind an [`ArborDb`](crate::ArborDb), and every handle that shares it:
/// one this process may write, or a file it opened read-only, since the system refuses to let it write the file.
///
/// A database opened read-only begins read transactions, and refuses every write transaction,
/// whatever principal a handle acts as ([`begin_write`](Self::begin_write)): it guards every write,
/// behind the calls that refuse a read-only handle before anything else, even where they would change nothing
/// ([`require_writable`](Self::require_writable)).
pub(crate) enum EngineDb {
    /// A database this process may write: a file opened to be read and written, or one kept in memory.
    Writable(Database),

    /// A database file opened read-only, under a lock that it shares with every other reader of the file:
    /// the system refuses to let this process write it.
    ReadOnly(ReadOnlyDatabase),
}

impl EngineDb {
    /// Creates a database file at `path`, or opens the database already there, to be read and written.
    pub(crate) fn create(path: &Path) -> AdbResult<Self> {
        Ok(Self::Writable(Database::create(path)?))
    }

    /// Opens the database file at `path`: to be read and written, where this process may write the file,
    /// and read-only where the system refuses to let it, on a file it may not write, or a read-only mount or medium.
    /// Any other failure of the engine fails the open, such as a file that another handle holds open.
    pub(crate) fn open(path: &Path) -> AdbResult<Self> {
        match Database::open(path) {
            Ok(db) => Ok(Self::Writable(db)),
            Err(error) if is_write_refused(&error) => Ok(Self::ReadOnly(ReadOnlyDatabase::open(path)?)),
            Err(error) => Err(error.into()),
        }
    }

    /// Creates a database kept entirely in memory.
    pub(crate) fn create_in_memory() -> AdbResult<Self> {
        let db = Database::builder().create_with_backend(InMemoryBackend::new())?;

        Ok(Self::Writable(db))
    }

    /// Whether the database is opened read-only, so that it refuses every write transaction.
    pub(crate) fn is_read_only(&self) -> bool {
        matches!(self, Self::ReadOnly(_))
    }

    /// Requires a database that may be written:
    /// fails with [`PermissionDenied`](AdbError::PermissionDenied) on one opened read-only.
    pub(crate) fn require_writable(&self) -> AdbResult<()> {
        self.writable()?;

        Ok(())
    }

    /// Begins a read transaction: a consistent snapshot of the database.
    pub(crate) fn begin_read(&self) -> Result<ReadTransaction, TransactionError> {
        match self {
            Self::Writable(db) => db.begin_read(),
            Self::ReadOnly(db) => db.begin_read(),
        }
    }

    /// Begins a write transaction, serialized against other writers:
    /// fails with [`PermissionDenied`](AdbError::PermissionDenied), and begins none, on a database opened read-only.
    pub(crate) fn begin_write(&self) -> AdbResult<WriteTransaction> {
        Ok(self.writable()?.begin_write()?)
    }

    /// The database to write: fails with [`PermissionDenied`](AdbError::PermissionDenied) on one opened read-only.
    fn writable(&self) -> AdbResult<&Database> {
        match self {
            Self::Writable(db) => Ok(db),
            Self::ReadOnly(_) => Err(AdbError::PermissionDenied(String::from(READ_ONLY))),
        }
    }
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
    use super::*;

    use std::{io, path::PathBuf};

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

        // The engine locks the file it opens: a second open fails, rather than fall back to a read-only one.
        assert!(matches!(EngineDb::open(&path), Err(AdbError::Engine(_))));
    }

    #[test]
    fn a_database_opened_read_only_reads_and_refuses_every_write() {
        let (_dir, path) = closed_db();

        // As `open` opens it where the system refuses to let the process write the file.
        let db = EngineDb::ReadOnly(ReadOnlyDatabase::open(&path).unwrap());
        assert!(db.is_read_only());
        assert!(db.begin_read().is_ok());

        let refusals = [
            ("require_writable", db.require_writable()),
            ("begin_write", db.begin_write().map(|_| ())),
        ];

        for (call, refused) in refusals {
            assert!(
                matches!(&refused, Err(AdbError::PermissionDenied(message)) if message == READ_ONLY),
                "{call}: {refused:?}"
            );
        }
    }

    #[test]
    fn a_database_opened_to_be_written_begins_write_transactions() {
        let db = EngineDb::create_in_memory().unwrap();

        assert!(!db.is_read_only());
        assert!(db.require_writable().is_ok());
        assert!(db.begin_write().is_ok());
    }
}
