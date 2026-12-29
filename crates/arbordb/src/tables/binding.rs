//! [`Binding`]: what the name that a handle was opened on leads to.

use std::sync::{Arc, OnceLock};

use super::TableState;

/// What the name that a handle was opened on leads to: the table that has it, or none, while no table does.
/// The first table that takes the name, as it is created or renamed, is the one that it leads to from then on,
/// under whatever name.
///
/// A commit binds it under the version lock, so that what it leads to is exact for whoever shares that lock.
pub(crate) struct Binding {
    /// The name.
    name:  Box<str>,
    /// The table, once one has the name.
    table: OnceLock<Arc<TableState>>,
}

impl Binding {
    /// The binding of `name`, which no table has.
    pub(super) fn free(name: &str) -> Self {
        Self {
            name:  Box::from(name),
            table: OnceLock::new(),
        }
    }

    /// The name of the table that it leads to, or its own, while it leads to none.
    pub(crate) fn name(&self) -> &str {
        match self.table.get() {
            Some(table) => table.name(),
            None => &self.name,
        }
    }

    /// The table that it leads to, or `None` while no table has its name.
    pub(crate) fn table(&self) -> Option<&Arc<TableState>> {
        self.table.get()
    }

    /// Has it lead to `table`, which takes its name.
    pub(super) fn bind(&self, table: Arc<TableState>) {
        let bound = self.table.set(table);

        debug_assert!(bound.is_ok(), "a table took the name of another one");
    }
}
