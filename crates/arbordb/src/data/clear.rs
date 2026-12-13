//! Clearing a container in its place, for the `store` of a list or a map to take the place of what it holds.

use super::Scalar;

use crate::{access::Writer, error::AdbResult, path::VPath};

/// Clears the container at `at`, a list when `list`, otherwise an object, and keeps it in its place:
/// a `Null` leaf takes its place, then an empty container of its kind takes the leaf's.
/// An element of a list keeps its index, and the elements after it theirs.
/// The `store` of a list or of a map clears so a container of its kind that holds more than it stores,
/// so that none of what it held survives.
///
/// It is not the `vacate` of an accessor operation (`access::replacement`), nor that of a derived enum,
/// which leave a `Null` leaf, or nothing, in place of a vnode for another to take:
/// it leaves a container of the same kind, emptied, for `store` to fill.
///
/// The in-memory writer that builds a value for `store` refuses that leaf where an earlier write placed the container,
/// as it refuses any second write at a vnode: a list or a map stored over one that the same `store` wrote,
/// and that holds more, is refused, rather than drop what the other wrote.
pub(super) fn clear_container<W: Writer>(writer: &W, at: &VPath, list: bool) -> AdbResult<()> {
    writer.put_scalar(at, Scalar::Null)?;

    writer.ensure_container(at, list)
}
