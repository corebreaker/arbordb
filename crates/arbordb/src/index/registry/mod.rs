//! The secondary-index registry, persisted in the reserved `$metadata` table.
//!
//! Every index definition lives in a single metadata value (a small blob under
//! `META_INDEX_REGISTRY_KEY`): index counts are tiny, so this keeps creation a
//! plain read-modify-write with no per-index key scheme to design. Each entry is
//! scoped by table name, so two tables may reuse an index name.
//! It tells as well whether the rows of its index hold the names that lead to their entities.

mod entry;
mod interface;
mod repository;

pub(crate) use self::{
    entry::IndexEntry,
    interface::{any, create, delete, ensure, for_table, has, hold_names, lookup},
    repository::MetaTable,
};

#[cfg(test)]
pub(crate) use self::interface::create_older;
