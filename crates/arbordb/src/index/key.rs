//! The physical key layout of a secondary-index entry in the shared `$index` table.
//!
//! Every entry begins with the index's globally-unique 4-byte id, so one table
//! holds every index's entries and each index occupies a contiguous key block.
//! A non-unique index appends the entity key as a tie-breaker after the columns;
//! a unique index omits it (the columns alone form the key) and carries the
//! entity in the value instead, so a duplicate column tuple is a key collision.
//! A unique tuple holding a `Null` column is the exception when the index keeps
//! `Null`s distinct, as it does by default: its key appends the entity too and never
//! collides, while its value still carries the entity (see the `physical` module).
//!
//! The value may hold more past the entity (see the `row` module).

use super::IndexId;
use crate::{error::AdbResult, AKey};

/// The byte length of the index id that begins an index key.
const ID_LEN: usize = 4;

/// The byte length of the entity key that ends a tie-broken index key, or begins the value of a row in a unique index.
pub(crate) const ENTITY_LEN: usize = 16;

/// The big-endian prefix shared by every entry of index `id`.
pub(crate) fn id_prefix(id: IndexId) -> [u8; ID_LEN] {
    id.0.to_be_bytes()
}

/// The bytes of `key` past the id of its index: its columns, then the entity where the key ends with it.
pub(crate) fn columns_of(key: &[u8]) -> &[u8] {
    key.get(ID_LEN..).unwrap_or_default()
}

/// The physical key of an index entry: `id · cols`, plus the entity key as a
/// tie-breaker when given — for every entry but one a unique index compares on its
/// columns alone (see the `physical` module).
pub(crate) fn entry_key(id: IndexId, cols: &[u8], entity: Option<AKey>) -> Vec<u8> {
    let mut key = Vec::with_capacity(ID_LEN + cols.len() + if entity.is_some() { ENTITY_LEN } else { 0 });
    key.extend_from_slice(&id_prefix(id));
    key.extend_from_slice(cols);

    if let Some(akey) = entity {
        key.extend_from_slice(&akey.into_bytes());
    }

    key
}

/// The entity that the row at `key`, which holds `value`, leads to: its key begins the value in a `unique` index,
/// even where the tuple holds a `Null`, and so also ends the key of the row with the entity.
/// In any other index, the entity ends the key of the row.
/// It fails with [`BadKey`](crate::AdbError::BadKey) on a row that holds no such key.
pub(crate) fn entity_of(key: &[u8], value: &[u8], unique: bool) -> AdbResult<AKey> {
    let entity = if unique {
        value.get(..ENTITY_LEN).unwrap_or(value)
    } else {
        &key[key.len().saturating_sub(ENTITY_LEN)..]
    };

    AKey::try_from_bytes(entity)
}
