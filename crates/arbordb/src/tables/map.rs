//! [`TableMap`]: the bindings of the names that handles were opened on.

use std::{
    collections::HashMap,
    sync::{Arc, Mutex, MutexGuard},
};

use smol_str::SmolStr;

use super::{Binding, TableState};
use crate::{
    cache::BlobCacheLimits,
    constants::VACANT_TABLE_ID,
    error::{AdbError, AdbResult},
};

/// The bindings of the names that handles were opened on, by name.
///
/// That of a name which a table has in the latest version of the database leads to this table,
/// and any other one leads to none yet: a commit that creates, renames or deletes a table keeps it so,
/// before it lets the version lock go. Nothing is known of a name that the map does not hold.
pub(crate) struct TableMap {
    /// The bindings.
    names:  Mutex<Names>,
    /// What a snapshot reads where no table has the name of its handle: a table that the engine does not hold.
    vacant: Arc<TableState>,
    /// What bounds the blob cache of each table.
    limits: BlobCacheLimits,
}

/// The bindings of a [`TableMap`], under its lock.
#[derive(Default)]
struct Names {
    /// The bindings, by name.
    bindings: HashMap<String, Arc<Binding>>,
    /// The tables that links led to, by identifier: one of the bindings leads to each of them.
    linked:   HashMap<SmolStr, Arc<TableState>>,
}

impl Names {
    /// Marks `table` as deleted: no binding leads to it any more.
    fn delete(&mut self, table: &TableState) {
        self.linked.remove(table.id());
        table.delete();
    }
}

impl TableMap {
    /// A map that holds no name yet, of a database where `limits` bound the blob cache of each table.
    pub(crate) fn new(limits: BlobCacheLimits) -> Self {
        Self {
            names: Mutex::default(),
            vacant: Arc::new(TableState::new(VACANT_TABLE_ID, VACANT_TABLE_ID, limits)),
            limits,
        }
    }

    /// Locks the bindings.
    fn names(&self) -> AdbResult<MutexGuard<'_, Names>> {
        self.names
            .lock()
            // no-coverage:start — only runs if the lock was poisoned by a panicking holder
            .map_err(|_| AdbError::CannotAccess(String::from("the lock of the tables was poisoned")))
        // no-coverage:stop
    }

    /// The binding of `name`, or `None` where the map does not hold it.
    pub(crate) fn get(&self, name: &str) -> AdbResult<Option<Arc<Binding>>> {
        Ok(self.names()?.bindings.get(name).map(Arc::clone))
    }

    /// Adds the binding of `name`, and returns it: one that leads to the table whose identifier is `id`,
    /// which has the name, or to none where no table has it. Where another thread added one first, it is that one.
    pub(crate) fn add(&self, name: &str, id: Option<&str>) -> AdbResult<Arc<Binding>> {
        let mut names = self.names()?;
        let binding = names.bindings.entry(name.to_string()).or_insert_with(|| {
            let binding = Binding::free(name);
            if let Some(id) = id {
                binding.bind(self.table(id, name));
            }

            Arc::new(binding)
        });

        Ok(Arc::clone(binding))
    }

    /// The table whose identifier is `id`, where a link led to it already ([`link`](Self::link)).
    pub(crate) fn linked(&self, id: &str) -> AdbResult<Option<Arc<TableState>>> {
        Ok(self.names()?.linked.get(id).map(Arc::clone))
    }

    /// The table named `name`, whose identifier is `id`, for a link that leads to it: the one that the binding of the
    /// name leads to, which the next link then finds by its identifier alone ([`linked`](Self::linked)).
    ///
    /// Where the name leads to another table, or to none, as once the table was renamed or deleted,
    /// it is one apart, with empty caches, which the map does not hold.
    pub(crate) fn link(&self, id: &str, name: &str) -> AdbResult<Arc<TableState>> {
        let mut names = self.names()?;

        let bound = names.bindings.get(name).and_then(|binding| binding.bound());
        let Some(table) = bound.filter(|table| table.id() == id).map(Arc::clone) else {
            return Ok(self.table(id, name));
        };

        names.linked.insert(SmolStr::new(id), Arc::clone(&table));

        Ok(table)
    }

    /// The table named `name`, whose identifier is `id`, with empty caches: the map does not hold it.
    pub(crate) fn table(&self, id: &str, name: &str) -> Arc<TableState> {
        Arc::new(TableState::new(id, name, self.limits))
    }

    /// What a snapshot reads where no table has the name of its handle: a table that the engine does not hold.
    pub(crate) fn vacant(&self) -> &Arc<TableState> {
        &self.vacant
    }

    /// Holds the bindings, for a commit that renames a table, or deletes it, to change them as soon as it is made.
    ///
    /// The commit calls this once it has the version lock, never before: a thread that opens a handle
    /// asks for the bindings while it shares that lock ([`DbInner::binding`](crate::db::DbInner::binding)),
    /// and each of the two would otherwise wait for the other without end.
    /// It does so before it is made, not after: this may fail, and nothing takes a commit back.
    pub(crate) fn hold(&self) -> AdbResult<HeldNames<'_>> {
        Ok(HeldNames {
            names:  self.names()?,
            tables: self,
        })
    }

    /// Retires what the caches of each table hold of the generations older than `generation`.
    /// Best-effort: a poisoned lock skips it, since a lookup only ever hits under its own generation anyway.
    pub(crate) fn retire_caches(&self, generation: u64) {
        // The lock is released before any cache lets its entries go.
        let tables: Vec<Arc<TableState>> = match self.names.lock() {
            Ok(names) => names
                .bindings
                .values()
                .filter_map(|binding| binding.bound().map(Arc::clone))
                .collect(),
            // no-coverage:start — only runs if a lock was poisoned by a panicking holder
            Err(_) => return,
            // no-coverage:stop
        };

        for table in tables {
            table.cache().retire(generation);
        }
    }
}

/// The bindings of a [`TableMap`], held by a commit that changes the name of a table, or deletes it:
/// nothing fails once the commit is made. They then follow, in memory,
/// the change that [`TableNames`](super::TableNames) records in the file.
pub(crate) struct HeldNames<'m> {
    /// The bindings.
    names:  MutexGuard<'m, Names>,
    /// The map that they are those of.
    tables: &'m TableMap,
}

impl HeldNames<'_> {
    /// Takes the binding of `name` out, and returns the table that it leads to,
    /// or `None` where no handle was opened on the table since the database was.
    fn take(&mut self, name: &str) -> Option<Arc<TableState>> {
        let binding = self.names.bindings.remove(name)?;

        binding.bound().map(Arc::clone)
    }

    /// Follows the rename of the table named `name`, whose identifier is `id`, to `new_name`, which no table had.
    /// The handles opened on that name lead to the table from now on, as those that led to it already do.
    pub(crate) fn follow_rename(mut self, id: &str, name: &str, new_name: &str) {
        let table = match self.take(name) {
            Some(table) => {
                table.rename(new_name);

                table
            }
            None => self.tables.table(id, new_name),
        };

        let binding = match self.names.bindings.remove(new_name) {
            Some(binding) if binding.bound().is_none() => binding,
            taken => {
                // A damaged file lost the table that has the name, whose last index was deleted since:
                // nothing is left of it, and it is gone as if it were deleted.
                if let Some(lost) = taken.as_ref().and_then(|binding| binding.bound()) {
                    self.names.delete(lost);
                }

                Arc::new(Binding::free(new_name))
            }
        };

        binding.bind(table);
        self.names.bindings.insert(new_name.to_string(), binding);
    }

    /// Follows the deletion of the table named `name`, which it returns
    /// where a handle was opened on it since the database was:
    /// each call through such a handle fails from now on, and the name is free.
    pub(crate) fn follow_deletion(mut self, name: &str) -> Option<Arc<TableState>> {
        let table = self.take(name)?;
        self.names.delete(&table);

        Some(table)
    }
}

#[cfg(test)]
mod tests {
    use std::assert_matches;

    use super::*;

    /// A map that holds no name yet.
    fn tables() -> TableMap {
        TableMap::new(BlobCacheLimits::default())
    }

    #[test]
    fn a_name_that_two_threads_add_at_once_has_one_binding() {
        let tables = tables();
        assert!(tables.get("users").unwrap().is_none());

        // Each thread found none, and looked for the table in a snapshot of one version.
        let first = tables.add("users", Some("users")).unwrap();
        let second = tables.add("users", Some("users")).unwrap();

        assert!(Arc::ptr_eq(&first, &second));
        assert!(Arc::ptr_eq(&first, &tables.get("users").unwrap().unwrap()));
    }

    #[test]
    fn a_binding_leads_to_the_first_table_that_takes_its_name() {
        let tables = tables();
        let users = tables.add("users", Some("users")).unwrap();
        let people = tables.add("people", None).unwrap();
        let table = Arc::clone(users.table().unwrap().unwrap());

        assert_matches!(people.table().map(|table| table.is_none()), Ok(true));
        assert_eq!(people.name(), "people");

        // Both lead to the table once it is renamed, and its former name is free again.
        tables.hold().unwrap().follow_rename("users", "users", "people");
        for binding in [&users, &people] {
            assert!(Arc::ptr_eq(binding.table().unwrap().unwrap(), &table));
            assert_eq!(binding.name(), "people");
        }

        assert!(tables.get("users").unwrap().is_none());

        // So they do once it is deleted, and another table of its name is not theirs.
        let deleted = tables.hold().unwrap().follow_deletion("people").unwrap();
        assert!(Arc::ptr_eq(&deleted, &table));

        let other = tables.add("people", Some("$table-0")).unwrap();
        for binding in [&users, &people] {
            assert_matches!(
                binding.table().map(drop),
                Err(AdbError::TableNotFound { table }) if table == "people"
            );
            assert_eq!(binding.name(), "people");
        }

        assert_eq!(other.table().unwrap().unwrap().id(), "$table-0");
    }

    #[test]
    fn a_link_leads_to_the_table_that_the_handles_opened_on_its_name_lead_to() {
        let tables = tables();
        let users = tables.add("users", Some("users")).unwrap();
        assert!(tables.linked("users").unwrap().is_none());

        // The next link finds the table at once, by its identifier, whatever its name becomes.
        let table = tables.link("users", "users").unwrap();
        assert!(Arc::ptr_eq(&table, users.table().unwrap().unwrap()));

        tables.hold().unwrap().follow_rename("users", "users", "people");
        assert!(Arc::ptr_eq(&table, &tables.linked("users").unwrap().unwrap()));
        assert_eq!(table.name(), "people");

        // Nothing is left of it once it is deleted.
        tables.hold().unwrap().follow_deletion("people").unwrap();
        assert!(tables.linked("users").unwrap().is_none());
    }

    #[test]
    fn a_link_followed_in_an_older_version_never_leads_to_the_table_that_took_the_name_since() {
        let tables = tables();
        tables.add("users", Some("users")).unwrap();
        tables.hold().unwrap().follow_rename("users", "users", "people");

        // The name that the table has in that version leads to none, then to another one.
        for other in [None, Some("$table-0")] {
            if other.is_some() {
                tables.add("users", other).unwrap();
            }

            let table = tables.link("users", "users").unwrap();
            assert_eq!((table.id(), table.name()), ("users", "users"));
            assert!(tables.linked("users").unwrap().is_none());
        }
    }

    #[test]
    fn a_change_of_a_table_that_no_handle_was_opened_on_reaches_those_that_wait_for_its_name() {
        let tables = tables();
        let people = tables.add("people", None).unwrap();

        tables.hold().unwrap().follow_rename("users", "users", "people");
        let table = people.table().unwrap().unwrap();
        assert_eq!((table.id(), table.name()), ("users", "people"));

        // Nothing leads to the other one, whose name is free afterwards.
        assert!(tables.hold().unwrap().follow_deletion("orders").is_none());
        assert!(tables.get("orders").unwrap().is_none());
    }
}
