//! [`TableState`]: one table of a database, which every handle and every transaction on it share.

use std::sync::{
    atomic::{AtomicBool, Ordering},
    OnceLock,
};

use crate::{
    cache::{BlobCacheLimits, PathCache},
    error::AdbError,
};

/// One table of a database: what the file calls it, what the application does, and its caches.
pub(crate) struct TableState {
    /// The identifier of the table, by which the engine holds it: it never changes.
    id:      Box<str>,
    /// The name that the table had when this state was made, which leads to those that it took since.
    name:    Name,
    /// Whether the table was deleted, for good.
    deleted: AtomicBool,
    /// The path and blob caches of the table.
    cache:   PathCache,
}

/// A name of a table, with the one that it took next.
///
/// The names of a table form a chain that only grows: one that a handle lends ([`Table::name`](crate::Table::name))
/// stays there for as long as the handle does, though another thread renames the table meanwhile.
struct Name {
    /// The name.
    text: Box<str>,
    /// The next one, once the table was renamed.
    next: OnceLock<Box<Name>>,
}

impl Name {
    /// The name `text`, the last one of its table.
    fn new(text: &str) -> Self {
        Self {
            text: Box::from(text),
            next: OnceLock::new(),
        }
    }

    /// The last name of the table, from this one on.
    fn last(&self) -> &Self {
        let mut name = self;
        while let Some(next) = name.next.get() {
            name = next;
        }

        name
    }
}

impl TableState {
    /// The table named `name`, whose identifier is `id`, with empty caches: `limits` bound that of the blobs.
    pub(super) fn new(id: &str, name: &str, limits: BlobCacheLimits) -> Self {
        Self {
            id:      Box::from(id),
            name:    Name::new(name),
            deleted: AtomicBool::new(false),
            cache:   PathCache::new(limits),
        }
    }

    /// The identifier of the table: what the file calls it, for as long as it exists.
    /// Whatever the file records of a table names it so.
    pub(crate) fn id(&self) -> &str {
        &self.id
    }

    /// The name of the table, or the last one that it had, once it was deleted: what the application calls it,
    /// and so each error that tells of it.
    pub(crate) fn name(&self) -> &str {
        &self.name.last().text
    }

    /// The path and blob caches of the table, which its snapshots share.
    pub(crate) fn cache(&self) -> &PathCache {
        &self.cache
    }

    /// The table, as what writes it takes it.
    #[cfg(feature = "entry-timestamps")]
    pub(super) fn table_ref(&self) -> TableRef<'_> {
        TableRef {
            id:                                   self.id(),
            #[cfg(feature = "permissions")]
            name:                                 self.name(),
        }
    }

    /// Whether the table was deleted.
    pub(super) fn is_deleted(&self) -> bool {
        self.deleted.load(Ordering::Acquire)
    }

    /// The failure of a call through a handle that led to the table, once it was deleted.
    pub(super) fn not_found(&self) -> AdbError {
        AdbError::TableNotFound {
            table: self.name().to_string(),
        }
    }

    /// Gives the table another name: its caller holds the version lock for itself alone.
    pub(super) fn rename(&self, name: &str) {
        let renamed = self.name.last().next.set(Box::new(Name::new(name)));

        debug_assert!(renamed.is_ok(), "two renames of one table ran at once");
    }

    /// Marks the table as deleted: its caller holds the version lock for itself alone.
    pub(super) fn delete(&self) {
        self.deleted.store(true, Ordering::Release);
    }
}

impl Drop for TableState {
    fn drop(&mut self) {
        // Each name goes in turn, rather than through a recursion as deep as the table was renamed times.
        let mut next = self.name.next.take();
        while let Some(mut name) = next {
            next = name.next.take();
        }
    }
}

/// A table, as what writes it takes it: its identifier, which each of its rows in `$inodes` is keyed by,
/// and its name, which each error tells.
#[cfg(feature = "entry-timestamps")]
#[derive(Clone, Copy)]
pub(crate) struct TableRef<'t> {
    /// The identifier of the table.
    pub(crate) id: &'t str,

    /// The name of the table.
    #[cfg(feature = "permissions")]
    pub(crate) name: &'t str,
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A table created under the name `users`.
    fn users() -> TableState {
        TableState::new("users", "users", BlobCacheLimits::default())
    }

    #[test]
    fn a_name_that_a_table_lends_outlives_its_renames() {
        let table = users();
        let first = table.name();

        table.rename("people");
        let second = table.name();
        table.rename("users");

        assert_eq!([first, second, table.name()], ["users", "people", "users"]);
        assert_eq!(table.id(), "users");
    }

    #[test]
    fn a_table_renamed_many_times_is_dropped_on_a_small_stack() {
        // A recursion through the names would take some ten megabytes there.
        let dropped = std::thread::Builder::new().stack_size(64 * 1024).spawn(|| {
            let table = users();
            let mut last = &table.name;

            // Appended by hand: each rename goes through all the names before it.
            for _ in 0..100_000 {
                last = last.next.get_or_init(|| Box::new(Name::new("people")));
            }

            drop(table);
        });

        dropped.unwrap().join().unwrap();
    }
}
