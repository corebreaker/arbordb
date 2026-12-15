//! The registry's free-function facade: thin wrappers that forward to
//! [`RegistryRepository`] so the rest of the crate never names the repository type.

use super::{
    super::IndexDef,
    IndexEntry,
    repository::{MetaTable, RegistryRepository},
};

use crate::error::AdbResult;
use redb::ReadableTable;

/// Registers `def` for `table`, returning whether a new index was created.
/// Idempotent (`Ok(false)`) when an identical definition is already registered
/// under the same name; errors with [`AdbError::SchemaMismatch`](crate::AdbError)
/// if the name is taken by a different definition, if it has no column ([`IndexDef::check_has_columns`]),
/// or if two columns read one path ([`IndexDef::check_distinct_columns`]),
/// and with [`AdbError::InvalidPath`](crate::AdbError)
/// if a column reads a path that the registry cannot record ([`IndexDef::check_recordable`]).
pub(crate) fn create(meta: &mut MetaTable<'_>, table: &str, def: &IndexDef) -> AdbResult<bool> {
    RegistryRepository::create(meta, table, def)
}

/// Registers `def` for `table` unless an index of its name is registered there already, whatever its definition,
/// returning whether it registered it: only then does it refuse what [`create`] refuses.
pub(crate) fn ensure(meta: &mut MetaTable<'_>, table: &str, def: &IndexDef) -> AdbResult<bool> {
    RegistryRepository::ensure(meta, table, def)
}

/// Looks up an index by `table` and `name`.
pub(crate) fn lookup<T: ReadableTable<&'static str, &'static [u8]>>(
    meta: &T,
    table: &str,
    name: &str,
) -> AdbResult<Option<IndexEntry>> {
    RegistryRepository::lookup(meta, table, name)
}

/// Returns every index registered on `table`.
pub(crate) fn for_table<T: ReadableTable<&'static str, &'static [u8]>>(
    meta: &T,
    table: &str,
) -> AdbResult<Vec<IndexEntry>> {
    RegistryRepository::for_table(meta, table)
}

/// Reports whether an index named `name` is registered on `table`, without
/// materializing any [`IndexDef`] (it decodes only each record's table and name).
pub(crate) fn has<T: ReadableTable<&'static str, &'static [u8]>>(meta: &T, table: &str, name: &str) -> AdbResult<bool> {
    RegistryRepository::has(meta, table, name)
}

/// Whether any index is registered at all, across every table — reading only the
/// registry's entry count.
pub(crate) fn any<T: ReadableTable<&'static str, &'static [u8]>>(meta: &T) -> AdbResult<bool> {
    RegistryRepository::any(meta)
}

/// Removes the index named `name` from `table`, returning the removed entry (or
/// `None` if absent) so its physical entries can be purged.
pub(crate) fn delete(meta: &mut MetaTable<'_>, table: &str, name: &str) -> AdbResult<Option<IndexEntry>> {
    RegistryRepository::delete(meta, table, name)
}
