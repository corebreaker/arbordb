//! The scan over the shared `$index` table: the rows of an index, from the first to the last,
//! or those alone whose columns begin with the values that a query gives.

use super::{IndexId, key};
use crate::error::AdbResult;
use redb::ReadableTable;

/// What a scan hands the key and the value of each row, and ends with its first failure.
pub(crate) type RowVisitor<'v> = dyn FnMut(&[u8], &[u8]) -> AdbResult<()> + 'v;

/// Hands `visit` the key and the value of each row of index `id` whose encoded columns begin with `cols`,
/// every row where it is empty, in ascending key order. It ends with the first failure of `visit`.
///
/// The rows of an index occupy one contiguous key block (the same leading id),
/// and those that share their first columns one block of it, so a single forward range scan from its lower bound,
/// stopping at the first row past it, covers exactly these rows (ids are never reused, so no other index shares one).
pub(crate) fn each_row<R>(
    index: &R,
    id: IndexId,
    cols: &[u8],
    mut visit: impl FnMut(&[u8], &[u8]) -> AdbResult<()>,
) -> AdbResult<()>
where
    R: ReadableTable<&'static [u8], &'static [u8]>, {
    let lower = [&key::id_prefix(id), cols].concat();

    for item in index.range(lower.as_slice()..)? {
        let (k, v) = item?;

        if !k.value().starts_with(&lower) {
            break;
        }

        visit(k.value(), v.value())?;
    }

    Ok(())
}
