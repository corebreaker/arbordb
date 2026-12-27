//! [`IndexEntry`] — one row of the registry: an [`IndexDef`] bound to its owning
//! table and the [`IndexId`] allocated to it, with the form of the rows that the index holds.

use super::super::IndexId;
use crate::index::definitions::IndexDef;

/// One registered index: its owning table, allocated id, and definition.
pub(crate) struct IndexEntry {
    /// The table this index belongs to.
    table:       String,
    /// The compact id allocated to this index.
    id:          IndexId,
    /// The index definition.
    def:         IndexDef,
    /// Whether each row of the index holds the names that lead to its entity.
    holds_names: bool,
}

impl IndexEntry {
    /// Binds `def` to its owning `table` and allocated `id`.
    /// Each row of the index `holds_names`, those that lead to its entity, or none does.
    pub(super) fn new(table: String, id: IndexId, def: IndexDef, holds_names: bool) -> Self {
        Self {
            table,
            id,
            def,
            holds_names,
        }
    }

    /// The table this index belongs to.
    pub(crate) fn table(&self) -> &str {
        &self.table
    }

    /// The compact id allocated to this index.
    pub(crate) fn id(&self) -> IndexId {
        self.id
    }

    /// The index definition.
    pub(crate) fn def(&self) -> &IndexDef {
        &self.def
    }

    /// Whether each row of the index holds the names that lead to its entity, and tells whether that entity
    /// holds a value (see the `row` module). Each index registered by this release does.
    /// One that ArborDb 1.0.0 registered holds none, until a repair gives them to it.
    pub(crate) fn holds_names(&self) -> bool {
        self.holds_names
    }

    /// Records that each row of the index holds the names that lead to its entity from now on.
    pub(super) fn hold_names(&mut self) {
        self.holds_names = true;
    }

    /// Consumes the entry, yielding its definition.
    pub(crate) fn into_def(self) -> IndexDef {
        self.def
    }
}
