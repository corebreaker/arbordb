//! [`Span`] — the rows of an index that a scan goes over.
//!
//! The rows of an index make one block of the shared `$index` table, since their keys all begin with its id.
//! Those that share their first columns make one block of it, which the next column orders:
//! so do those of them whose next column stands in a range.
//! A scan thus reads the rows that a query matches, and no other.

use std::ops::{
    Bound::{self, Excluded, Included, Unbounded},
    Range,
};

use super::{key, ordered, registry::IndexEntry, Direction, IndexId};
use crate::{
    data::Scalar,
    error::{AdbError, AdbResult},
};

/// The range that a query gives a column: its lower bound, then its upper one, by the order of the values,
/// whatever that of the column is.
pub(crate) type ScalarRange = (Bound<Scalar>, Bound<Scalar>);

/// A contiguous block of the rows of an index.
pub(crate) struct Span {
    /// The least key that a row of the block may have.
    start: Vec<u8>,
    /// The least key past those of the block.
    end:   Vec<u8>,
}

impl Span {
    /// Every row of index `id`.
    pub(crate) fn of(id: IndexId) -> Self {
        Self::beginning_with(key::id_prefix(id).to_vec())
    }

    /// The rows of index `entry` whose first columns equal `prefix`, and whose next one stands in `range`:
    /// none where its lower bound is above the upper one.
    ///
    /// On a side that it leaves open, a range goes as far as its other bound [reaches](ordered::reach).
    ///
    /// It fails where the index has fewer columns than the query bounds ([`IndexArity`](AdbError::IndexArity)),
    /// or where the range goes from a type to another one ([`TypeMismatch`](AdbError::TypeMismatch)),
    /// whose values all stand after those of the first, whatever they are. `Null` is below the values of any type.
    pub(crate) fn of_query(entry: &IndexEntry, prefix: &[Scalar], (lower, upper): &ScalarRange) -> AdbResult<Self> {
        let columns = entry.def().columns();
        let scalars = [lower, upper].map(|bound| match bound {
            Included(scalar) | Excluded(scalar) => Some(scalar),
            Unbounded => None,
        });

        // A range bounds one more column, unless it is open on both sides.
        let bound = scalars[0].or(scalars[1]);
        let got = prefix.len() + usize::from(bound.is_some());
        if got > columns.len() {
            return Err(AdbError::IndexArity {
                index: entry.def().name().to_string(),
                expected: columns.len(),
                got,
            });
        }

        // The keys of few queries outgrow this room.
        let mut start = Vec::with_capacity(64);
        start.extend_from_slice(&key::id_prefix(entry.id()));
        entry.def().append_columns(&mut start, prefix);

        let rows = Self::beginning_with(start);
        let Some(bound) = bound else {
            return Ok(rows);
        };

        let descending = columns[prefix.len()].direction() == Direction::Desc;

        // Scalars of one type may go by several names, as the addresses of IPv4 and of IPv6 do:
        // a range goes from either to the other, as far as an open one reaches from each.
        if let [Some(lower), Some(upper)] = scalars
            && ![lower, upper].contains(&&Scalar::Null)
            && lower.type_str() != upper.type_str()
            && ordered::reach(lower, descending) != ordered::reach(upper, descending)
        {
            return Err(AdbError::TypeMismatch {
                expected: lower.type_str(),
                found:    upper.type_str(),
            });
        }

        // What begins the keys of the rows whose column holds `scalar`,
        let at = |scalar: &Scalar| {
            let mut key = rows.start.clone();
            ordered::encode_scalar(&mut key, scalar, descending);

            key
        };

        // and those of the first rows, or of the last ones, on a side that the range leaves open.
        let (from, to) = ordered::reach(bound, descending);
        let open = |tag: u8| [rows.start.as_slice(), &[tag]].concat();

        // The greatest values of a descending column come first.
        let (first, last) = if descending { (upper, lower) } else { (lower, upper) };

        Ok(Self {
            start: match first {
                Included(scalar) => at(scalar),
                Excluded(scalar) => past(at(scalar)),
                Unbounded => open(from),
            },
            end:   match last {
                Included(scalar) => past(at(scalar)),
                Excluded(scalar) => at(scalar),
                Unbounded => past(open(to)),
            },
        })
    }

    /// The rows whose keys begin with `prefix`, which begins the key of a row.
    fn beginning_with(prefix: Vec<u8>) -> Self {
        Self {
            end:   past(prefix.clone()),
            start: prefix,
        }
    }

    /// The keys of the block: the range of them that a scan asks the engine for.
    pub(super) fn keys(&self) -> Range<&[u8]> {
        self.start.as_slice()..self.end.as_slice()
    }
}

/// The least key past every one that begins with `prefix`, itself the beginning of the key of a row.
fn past(mut prefix: Vec<u8>) -> Vec<u8> {
    while prefix.pop_if(|byte| *byte == u8::MAX).is_some() {}

    // One byte is left at least: the id of an index, which begins the key, never takes its highest bit.
    let last = prefix.pop().map(|byte| byte + 1);
    prefix.extend(last);

    prefix
}
