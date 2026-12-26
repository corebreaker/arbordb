//! The scans over the shared `$index` table: that of a query, over a prefix of the columns of an index,
//! and that of an index as a whole.

use super::{IndexId, key};
use crate::{error::AdbResult, AKey};
use redb::ReadableTable;

/// Every entity of index `id` whose encoded columns start with `cols_prefix`, in
/// ascending key order (see [`key::entity_of`]).
pub(crate) fn scan_prefix<R>(index: &R, id: IndexId, cols_prefix: &[u8], unique: bool) -> AdbResult<Vec<AKey>>
where
    R: ReadableTable<&'static [u8], &'static [u8]>, {
    let mut lower = key::id_prefix(id).to_vec();
    lower.extend_from_slice(cols_prefix);

    let mut entities = Vec::new();
    for item in index.range(lower.as_slice()..)? {
        let (k, v) = item?;
        let bytes = k.value();

        if !bytes.starts_with(&lower) {
            break;
        }

        entities.push(key::entity_of(bytes, v.value(), unique)?);
    }

    Ok(entities)
}

/// Hands `visit` the key and the value of each row of index `id`, in ascending key order.
/// They occupy one contiguous key block (the same leading id),
/// so a single forward range scan from that id's lower bound, stopping at the first differing id,
/// covers exactly this index (ids are never reused, so no other index shares one).
pub(super) fn each_row<R>(index: &R, id: IndexId, mut visit: impl FnMut(&[u8], &[u8])) -> AdbResult<()>
where
    R: ReadableTable<&'static [u8], &'static [u8]>, {
    let prefix = key::id_prefix(id);

    for item in index.range(prefix.as_slice()..)? {
        let (k, v) = item?;

        if !k.value().starts_with(&prefix) {
            break;
        }

        visit(k.value(), v.value());
    }

    Ok(())
}
