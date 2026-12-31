//! [`Segment`]: one component of a [`VPath`](super::VPath) — a field name or a list index.

use smol_str::SmolStr;

/// One component of a [`VPath`](super::VPath).
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub enum Segment {
    /// An object field name, e.g. `h` in `a/h`. Held as a [`SmolStr`]: field names
    /// are short and immutable, so this keeps a name inline (no heap allocation)
    /// on the hot path where every child navigation appends one to a path.
    Name(SmolStr),
    /// A zero-based list index, e.g. `5` in `a/t[5]`, of 64 bits whatever the platform:
    /// one too large for its `usize` leads to no element there.
    Index(u64),
}

/// The position, in a list, of the element that the segment [`Index`](Segment::Index) of `index` leads to.
///
/// A platform of 32 bits has no `usize` for each index: one that it does not hold leads past the end of every list,
/// where an `as` would drop the upper half of the index, and so lead to another element.
#[inline]
pub(crate) fn position(index: u64) -> usize {
    // A list holds `usize::MAX` elements at most, and the last one stands just before that position.
    usize::try_from(index).unwrap_or(usize::MAX)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_index_that_the_platform_does_not_hold_leads_past_the_end_of_every_list() {
        for index in [0, 7, u64::from(u32::MAX), 1 << 32, (1 << 32) + 1, u64::MAX] {
            assert_eq!(position(index) as u64, index.min(usize::MAX as u64), "{index}");
        }

        // The longest list of all, whose elements take no room.
        assert_eq!([(); usize::MAX].get(position(u64::MAX)), None);
    }
}
