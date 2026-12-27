//! The requirements a database records in `$metadata` once its indexes rely on
//! something ArborDb 1.0.0 cannot maintain, so that release refuses to open the file
//! rather than corrupt it:
//!
//! - `unique-nulls-distinct`, once a unique index keeps a column tuple holding a `Null` distinct by keying its entry
//!   with the entity too: 1.0.0 would leave that entry stale once the entity changed.
//! - `unique-nulls-not-distinct`, once a unique index whose `Null`s are not distinct is registered: 1.0.0 would read it
//!   as plain unique, and record it so whenever it rewrote the registry, which would make its `Null`s distinct.
//! - `index-column-aliases`, once an index with a column that reads aliases is registered: 1.0.0 would read the flag
//!   that marks such a column as an unknown direction, and so could decode no registry that holds it.
//! - `index-entry-names`, once an index whose rows hold the names that lead to their entities is registered, as each
//!   one is now, or an older one is repaired into it: 1.0.0 would read the flag that marks such an index as a part of
//!   its id, and so find none of its rows, and write others.

use super::{IndexDef, Nulls};
use crate::{
    constants::{
        INDEX_COLUMN_ALIASES_FEATURE,
        INDEX_ENTRY_NAMES_FEATURE,
        UNIQUE_NULLS_DISTINCT_FEATURE,
        UNIQUE_NULLS_NOT_DISTINCT_FEATURE,
    },
    db::DbInner,
    engine::{META_TABLE, require_feature},
    error::AdbResult,
};

use redb::{Table, WriteTransaction};

/// Records in `txn`'s `$metadata` that the database requires the
/// `unique-nulls-distinct` feature, unless `inner` knows the file does already.
///
/// Call it before committing a transaction that wrote a unique-index entry keeping
/// its `Null` distinct (see [`maintenance::insert`](super::maintenance::insert)).
/// Returns whether it recorded the requirement; if so, call
/// [`DbInner::mark_requires_unique_nulls_distinct`] once `txn` commits.
pub(crate) fn require_unique_nulls_distinct(txn: &WriteTransaction, inner: &DbInner) -> AdbResult<bool> {
    if inner.requires_unique_nulls_distinct() {
        return Ok(false);
    }

    let mut meta = txn.open_table(META_TABLE)?;
    require_feature(&mut meta, UNIQUE_NULLS_DISTINCT_FEATURE)?;

    Ok(true)
}

/// Records in `meta` that the database requires the `unique-nulls-not-distinct`
/// feature when `def`, which is being registered, is a unique index whose `Null`s
/// are not distinct. Idempotent, and cheap enough for the rare registration.
pub(crate) fn require_unique_nulls_not_distinct(
    meta: &mut Table<'_, &'static str, &'static [u8]>,
    def: &IndexDef,
) -> AdbResult<()> {
    if def.nulls() == Nulls::NotDistinct {
        require_feature(meta, UNIQUE_NULLS_NOT_DISTINCT_FEATURE)?;
    }

    Ok(())
}

/// Records in `meta` that the database requires the `index-column-aliases` feature
/// when `def`, which is being registered, has a column with aliases.
/// Idempotent, and cheap enough for the rare registration.
pub(crate) fn require_column_aliases(
    meta: &mut Table<'_, &'static str, &'static [u8]>,
    def: &IndexDef,
) -> AdbResult<()> {
    if def.columns().iter().any(|column| !column.aliases().is_empty()) {
        require_feature(meta, INDEX_COLUMN_ALIASES_FEATURE)?;
    }

    Ok(())
}

/// Records in `meta` that the database requires the `index-entry-names` feature,
/// as an index whose rows hold the names that lead to their entities is being registered.
/// Idempotent, and cheap enough for the rare registration.
pub(crate) fn require_entry_names(meta: &mut Table<'_, &'static str, &'static [u8]>) -> AdbResult<()> {
    require_feature(meta, INDEX_ENTRY_NAMES_FEATURE)
}
