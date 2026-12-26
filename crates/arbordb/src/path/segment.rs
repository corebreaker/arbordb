//! [`Segment`]: one component of a [`VPath`](super::VPath) — a field name or a list index.

use smol_str::SmolStr;

/// One component of a [`VPath`](super::VPath).
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub enum Segment {
    /// An object field name, e.g. `h` in `a/h`. Held as a [`SmolStr`]: field names
    /// are short and immutable, so this keeps a name inline (no heap allocation)
    /// on the hot path where every child navigation appends one to a path.
    Name(SmolStr),
    /// A zero-based list index, e.g. `5` in `a/t[5]`.
    Index(u64),
}
