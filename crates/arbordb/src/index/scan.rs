//! The scan over the shared `$index` table: the rows of an index, or a block of them, in either order.

use std::ops::ControlFlow;

use redb::ReadableTable;

use super::{IndexId, Span};
use crate::{engine::EngineResult, error::AdbResult};

/// What a scan hands the key and the value of each row: it tells whether the scan goes on to the next one,
/// and ends it with its first failure.
pub(crate) type RowVisitor<'v> = dyn FnMut(&[u8], &[u8]) -> AdbResult<ControlFlow<()>> + 'v;

/// Hands `visit` the key and the value of each row of index `id`, in ascending key order.
/// It ends with the first failure of `visit`.
pub(crate) fn each_row<R>(
    index: &R,
    id: IndexId,
    mut visit: impl FnMut(&[u8], &[u8]) -> AdbResult<()>,
) -> AdbResult<()>
where
    R: ReadableTable<&'static [u8], &'static [u8]>, {
    each_row_of(index, &Span::of(id), false, |key, value| {
        visit(key, value).map(ControlFlow::Continue)
    })
}

/// Hands `visit` the key and the value of each of `rows`, in ascending key order, or in the reverse one
/// where it goes `backward`. It reads no row past the one at which `visit` breaks off, or fails.
pub(crate) fn each_row_of<R>(
    index: &R,
    rows: &Span,
    backward: bool,
    mut visit: impl FnMut(&[u8], &[u8]) -> AdbResult<ControlFlow<()>>,
) -> AdbResult<()>
where
    R: ReadableTable<&'static [u8], &'static [u8]>, {
    let mut rows = index.range(rows.keys()).engine()?;
    let mut next = || if backward { rows.next_back() } else { rows.next() };

    loop {
        // The row is read where the engine left it: a `?` would move it, and so copy each one.
        let row = next();
        let Some(Ok((key, value))) = &row else {
            return row.transpose().map(drop).engine();
        };

        if visit(key.value(), value.value())?.is_break() {
            return Ok(());
        }
    }
}
