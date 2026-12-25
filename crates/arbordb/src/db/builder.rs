//! [`ArborDbBuilder`]: configures a database before creating or opening it.

use super::ArborDb;
use crate::{cache::BlobCacheLimits, engine::EngineDb, error::AdbResult};

use std::path::Path;

/// Configures an [`ArborDb`] before creating or opening it — start from
/// [`ArborDb::builder`]. Every setting has a default, which [`ArborDb::create`],
/// [`ArborDb::open`] and [`ArborDb::create_in_memory`] use.
///
/// # The blob cache
///
/// Each table keeps a private copy of the entries it reads — a file's value or a
/// directory's listing — up to a size limit, so that reading one again, with no commit
/// in between, skips the engine lookup. A larger entry is read in place, straight from
/// the engine's page, on every read: it is never copied. A commit empties the caches,
/// so the first read of a cached entry after it pays for the copy. Raising the limit
/// trades that cold cost for faster warm reads of larger entries.
///
/// ```
/// use arbordb::ArborDb;
///
/// // Keep copies of entries up to 256 KiB, within 128 MiB per table.
/// let db = ArborDb::builder()
///     .blob_cache_max_entry_size(256 * 1024)
///     .blob_cache_size(128 * 1024 * 1024)
///     .create_in_memory()?;
///
/// let table = db.open_table("t")?;
/// # Ok::<(), arbordb::AdbError>(())
/// ```
#[derive(Clone, Debug, Default)]
pub struct ArborDbBuilder {
    /// How much each table's blob cache keeps.
    blob_cache: BlobCacheLimits,
}

impl ArborDbBuilder {
    /// A builder holding the default configuration.
    pub fn new() -> Self {
        Self::default()
    }

    /// Sets the largest entry, in bytes, each table's blob cache keeps a copy of —
    /// 64 KiB by default. A larger entry is read in place, out of the engine's page,
    /// on every read. `0` turns the blob cache off: every read then borrows the page.
    pub fn blob_cache_max_entry_size(&mut self, bytes: usize) -> &mut Self {
        self.blob_cache.max_entry = bytes;

        self
    }

    /// Sets the most memory, in bytes, each table's blob cache holds at once — 32 MiB
    /// by default. Each entry counts its own bytes plus a small fixed bookkeeping cost;
    /// once the cache is full, the least recently used entries go first, and an entry
    /// that cannot fit at all is never copied. `0` turns the blob cache off.
    pub fn blob_cache_size(&mut self, bytes: usize) -> &mut Self {
        self.blob_cache.size = bytes;

        self
    }

    /// Opens the database at `path` to be read and written, or creates one where the file is missing or empty:
    /// a database already there keeps its tables and values — see [`ArborDb::create`].
    pub fn create(&self, path: impl AsRef<Path>) -> AdbResult<ArborDb> {
        ArborDb::wrap(EngineDb::create(path.as_ref())?, self.blob_cache)
    }

    /// Opens an existing database file at `path`: read-only where the system refuses to let this process write it —
    /// see [`ArborDb::open`].
    pub fn open(&self, path: impl AsRef<Path>) -> AdbResult<ArborDb> {
        ArborDb::wrap(EngineDb::open(path.as_ref())?, self.blob_cache)
    }

    /// Creates a database kept entirely in memory (useful for tests) — see
    /// [`ArborDb::create_in_memory`].
    pub fn create_in_memory(&self) -> AdbResult<ArborDb> {
        ArborDb::wrap(EngineDb::create_in_memory()?, self.blob_cache)
    }

    /// Opens the database at `path` and authenticates as `user` — see
    /// [`ArborDb::open_with_authentication`].
    #[cfg(feature = "permissions")]
    pub fn open_with_authentication(&self, path: impl AsRef<Path>, user: &str, password: &str) -> AdbResult<ArborDb> {
        self.open(path)?.with_authentication(user, password)
    }
}
