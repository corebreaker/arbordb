//! [`TableMap`]: the bindings of the names that handles were opened on.

use std::{
    collections::HashMap,
    sync::{Arc, Mutex, MutexGuard},
};

use super::{Binding, TableState};
use crate::{
    cache::BlobCacheLimits,
    constants::VACANT_TABLE_ID,
    error::{AdbError, AdbResult},
};

/// The bindings of the names that handles were opened on, by name.
///
/// That of a name which a table has in the latest version of the database leads to this table,
/// and any other one leads to none yet: a commit that creates or renames a table keeps it so,
/// before it lets the version lock go. Nothing is known of a name that the map does not hold.
pub(crate) struct TableMap {
    /// The bindings.
    bindings: Mutex<HashMap<String, Arc<Binding>>>,
    /// What a snapshot reads where no table has the name of its handle: a table that the engine does not hold.
    vacant:   Arc<TableState>,
    /// What bounds the blob cache of each table.
    limits:   BlobCacheLimits,
}

impl TableMap {
    /// A map that holds no name yet, of a database where `limits` bound the blob cache of each table.
    pub(crate) fn new(limits: BlobCacheLimits) -> Self {
        Self {
            bindings: Mutex::new(HashMap::new()),
            vacant: Arc::new(TableState::new(VACANT_TABLE_ID, VACANT_TABLE_ID, limits)),
            limits,
        }
    }

    /// Locks the bindings.
    fn bindings(&self) -> AdbResult<MutexGuard<'_, HashMap<String, Arc<Binding>>>> {
        self.bindings
            .lock()
            // no-coverage:start — only runs if the lock was poisoned by a panicking holder
            .map_err(|_| AdbError::CannotAccess(String::from("the lock of the tables was poisoned")))
        // no-coverage:stop
    }

    /// The binding of `name`, or `None` where the map does not hold it.
    pub(crate) fn get(&self, name: &str) -> AdbResult<Option<Arc<Binding>>> {
        Ok(self.bindings()?.get(name).map(Arc::clone))
    }

    /// Adds the binding of `name`, and returns it: one that leads to the table whose identifier is `id`,
    /// which has the name, or to none where no table has it. Where another thread added one first, it is that one.
    pub(crate) fn add(&self, name: &str, id: Option<&str>) -> AdbResult<Arc<Binding>> {
        let mut bindings = self.bindings()?;
        let binding = bindings.entry(name.to_string()).or_insert_with(|| {
            let binding = Binding::free(name);
            if let Some(id) = id {
                binding.bind(self.table(id, name));
            }

            Arc::new(binding)
        });

        Ok(Arc::clone(binding))
    }

    /// The table named `name`, whose identifier is `id`, with empty caches: the map does not hold it.
    pub(crate) fn table(&self, id: &str, name: &str) -> Arc<TableState> {
        Arc::new(TableState::new(id, name, self.limits))
    }

    /// What a snapshot reads where no table has the name of its handle: a table that the engine does not hold.
    pub(crate) fn vacant(&self) -> &Arc<TableState> {
        &self.vacant
    }

    /// Holds the bindings, for a commit that renames a table to change them as soon as it is made.
    pub(crate) fn hold(&self) -> AdbResult<HeldNames<'_>> {
        Ok(HeldNames {
            bindings: self.bindings()?,
            tables:   self,
        })
    }

    /// Retires what the caches of each table hold of the generations older than `generation`.
    /// Best-effort: a poisoned lock skips it, since a lookup only ever hits under its own generation anyway.
    pub(crate) fn retire_caches(&self, generation: u64) {
        // The lock is released before any cache lets its entries go.
        let tables: Vec<Arc<TableState>> = match self.bindings.lock() {
            Ok(bindings) => bindings
                .values()
                .filter_map(|binding| binding.table().map(Arc::clone))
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

/// The bindings of a [`TableMap`], held by a commit that changes the name of a table:
/// nothing fails once the commit is made.
pub(crate) struct HeldNames<'m> {
    /// The bindings.
    bindings: MutexGuard<'m, HashMap<String, Arc<Binding>>>,
    /// The map that they are those of.
    tables:   &'m TableMap,
}

impl HeldNames<'_> {
    /// Takes the binding of `name` out, and returns the table that it leads to,
    /// or `None` where no handle was opened on the table since the database was.
    fn take(&mut self, name: &str) -> Option<Arc<TableState>> {
        let binding = self.bindings.remove(name)?;

        binding.table().map(Arc::clone)
    }

    /// Gives the table named `name`, whose identifier is `id`, the name `new_name`, which no table has.
    /// The handles opened on that name lead to the table from now on, as those that led to it already do.
    pub(crate) fn rename(mut self, id: &str, name: &str, new_name: &str) {
        let table = match self.take(name) {
            Some(table) => {
                table.rename(new_name);

                table
            }
            None => self.tables.table(id, new_name),
        };

        let binding = match self.bindings.remove(new_name) {
            Some(binding) if binding.table().is_none() => binding,
            _ => Arc::new(Binding::free(new_name)),
        };

        binding.bind(table);
        self.bindings.insert(new_name.to_string(), binding);
    }
}

#[cfg(test)]
mod tests {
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
        let table = Arc::clone(users.table().unwrap());

        assert!(people.table().is_none());
        assert_eq!(people.name(), "people");

        // Both lead to the table once it is renamed, and its former name is free again.
        tables.hold().unwrap().rename("users", "users", "people");
        for binding in [&users, &people] {
            assert!(Arc::ptr_eq(binding.table().unwrap(), &table));
            assert_eq!(binding.name(), "people");
        }

        assert!(tables.get("users").unwrap().is_none());
    }

    #[test]
    fn a_change_of_a_table_that_no_handle_was_opened_on_reaches_those_that_wait_for_its_name() {
        let tables = tables();
        let people = tables.add("people", None).unwrap();

        tables.hold().unwrap().rename("users", "users", "people");
        let table = people.table().unwrap();
        assert_eq!((table.id(), table.name()), ("users", "people"));
    }
}
