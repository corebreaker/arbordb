//! [`ArborDbBuilder`]: configures a database before creating or opening it.

use std::path::Path;

use super::{ArborDb, Settings};
use crate::{engine::EngineDb, error::AdbResult};

/// Configures an [`ArborDb`] before creating or opening it — start from
/// [`ArborDb::builder`]. Every setting has a default, which [`ArborDb::create`],
/// [`ArborDb::open`] and [`ArborDb::create_in_memory`] use.
/// The file records none of them: an application chooses them each time it opens its database.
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
    /// What the application chose so far.
    settings: Settings,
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
        self.settings.blob_cache.max_entry = bytes;

        self
    }

    /// Sets the most memory, in bytes, each table's blob cache holds at once — 32 MiB
    /// by default. Each entry counts its own bytes plus a small fixed bookkeeping cost;
    /// once the cache is full, the least recently used entries go first, and an entry
    /// that cannot fit at all is never copied. `0` turns the blob cache off.
    pub fn blob_cache_size(&mut self, bytes: usize) -> &mut Self {
        self.settings.blob_cache.size = bytes;

        self
    }

    /// Sets how deep a value may be nested: how many steps below its root a vnode stands at most,
    /// that is, how many segments the longest path in it has — 128 by default.
    /// `0` leaves room for a scalar alone, or for a container that holds nothing.
    ///
    /// The code that stores a value, loads it or drops it calls itself at each step down,
    /// on the stack of the thread that calls ArborDb, and a stack that overflows ends the process.
    /// So a store of a deeper value is refused, as is a read that goes further down
    /// ([`AdbError::TooDeep`](crate::AdbError::TooDeep)).
    ///
    /// # How deep a stack goes
    ///
    /// How many steps down the heaviest of the types measured goes before the stack overflows, on 64-bit Windows
    /// (another target, or another compiler, may move these numbers):
    ///
    /// | Stack | Build that is not optimized | Optimized build |
    /// |-------|-----------------------------|-----------------|
    /// | 1 MiB | 140                         | 828             |
    /// | 2 MiB | 289                         | 1,691           |
    /// | 4 MiB | 587                         | 3,415           |
    /// | 8 MiB | 1,182                       | 6,865           |
    ///
    /// The default limit fits the smallest of them, that of a main thread on Windows.
    /// A thread that the standard library starts has 2 MiB,
    /// unless [`stack_size`](std::thread::Builder::stack_size) gives it another size.
    /// Stay well below what a stack holds: a type of your own may take more of it at each step,
    /// and the code that calls ArborDb takes its share.
    ///
    /// **Past what the stack holds, a deep value overflows it again, and the process ends:**
    /// one of your own, and a corrupted one as well, in a file that anyone may have made.
    /// A megabyte is enough for one of a hundred thousand steps.
    /// So set the limit that your values need, with the stacks that hold it, rather than the highest one.
    ///
    /// # What depth costs
    ///
    /// The time and the memory that a [`load`](crate::txn::ReadTxn::load)
    /// or a [`store`](crate::txn::WriteTxn::store) takes grow with the size of the value,
    /// however deep its parts stand: a part costs the same at the top as thousands of steps down.
    ///
    /// The store of a type that is stored as another one (`into`) is an exception, where it holds values of itself:
    /// `into` is given a copy of each of them, with all that it holds, so that a chain of them
    /// takes a time that grows with the square of its depth.
    ///
    /// # Values stored under another limit
    ///
    /// A value stored where the limit was higher, or by ArborDb 1.0, which had none, is sound.
    /// It is read down to the limit, a field at a time, and it is copied, moved, replaced and removed as any other.
    /// A `load` that goes further down is refused, and so is a write through an accessor that would rewrite it whole.
    ///
    /// ```
    /// use std::thread;
    ///
    /// use arbordb::{data::Scalar, AdbResult, ArborDb, Table, Value};
    ///
    /// /// Stores a number nested in a thousand lists, and loads it.
    /// fn round_trip(table: &Table) -> AdbResult<()> {
    ///     let value = (0..1_000).fold(Value::Leaf(Scalar::I64(1)), |value, _| {
    ///         Value::List(vec![value])
    ///     });
    ///
    ///     let w = table.write()?;
    ///     w.store_value("deep", &value)?;
    ///     assert_eq!(w.load_value("deep")?, Some(value));
    ///
    ///     w.commit()
    /// }
    ///
    /// let db = ArborDb::builder().max_depth(1_000).create_in_memory()?;
    /// let table = db.open_table("t")?;
    ///
    /// // A thread whose stack holds such a value, whatever the build.
    /// let deep = thread::Builder::new()
    ///     .stack_size(16 * 1024 * 1024)
    ///     .spawn(move || round_trip(&table));
    /// deep.unwrap().join().unwrap()?;
    /// # Ok::<(), arbordb::AdbError>(())
    /// ```
    pub fn max_depth(&mut self, steps: u32) -> &mut Self {
        self.settings.max_depth = steps;

        self
    }

    /// Opens the database at `path` to be read and written, or creates one where the file is missing or empty:
    /// a database already there keeps its tables and values — see [`ArborDb::create`].
    pub fn create(&self, path: impl AsRef<Path>) -> AdbResult<ArborDb> {
        ArborDb::wrap(EngineDb::create(path.as_ref())?, self.settings)
    }

    /// Opens an existing database file at `path`: read-only where the system refuses to let this process write it —
    /// see [`ArborDb::open`].
    pub fn open(&self, path: impl AsRef<Path>) -> AdbResult<ArborDb> {
        ArborDb::wrap(EngineDb::open(path.as_ref())?, self.settings)
    }

    /// Creates a database kept entirely in memory (useful for tests) — see
    /// [`ArborDb::create_in_memory`].
    pub fn create_in_memory(&self) -> AdbResult<ArborDb> {
        ArborDb::wrap(EngineDb::create_in_memory()?, self.settings)
    }

    /// Opens the database at `path` and authenticates as `user` — see
    /// [`ArborDb::open_with_authentication`].
    #[cfg(feature = "permissions")]
    pub fn open_with_authentication(&self, path: impl AsRef<Path>, user: &str, password: &str) -> AdbResult<ArborDb> {
        self.open(path)?.with_authentication(user, password)
    }
}
