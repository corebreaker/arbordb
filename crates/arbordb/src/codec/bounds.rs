//! What bounds a read, whatever the bytes that it is given.
//!
//! An entry may hold any bytes: the engine checks none of them on an ordinary open, and a file may come from anyone.
//! A read so trusts none of them, and ends with a value or an error, never with the process:
//!
//! - a **count** sizes nothing until the bytes that follow it could hold that many entries ([`room`]), and makes no
//!   more room at once than [`capacity`] allows;
//! - an **offset** leads from a vnode to one that stands before it, as the encoder lays them out, children first, and
//!   to none that stands more than [`MAX_DEPTH`] steps below the root of its value: each walk down a value so ends,
//!   within the stack of its thread;
//! - a walk over a whole value reads each byte of its blob **once** ([`Unread`]): where two offsets led to one vnode, a
//!   few hundred bytes would otherwise make a value of any size.

use crate::error::{AdbError, AdbResult};

use std::cell::Cell;

/// How many steps below the root of its value a vnode stands at most: how many segments its path has.
///
/// The code that stores a value, loads it, or drops it, calls itself for each step down,
/// and a stack that overflows ends the process, whoever built the value.
/// The smallest stack that matters is the 1 MiB of a main thread on Windows,
/// and a build that is not optimized takes the most of it: 128 steps fit there.
/// `serde_json` sets about the same limit, for the same reason.
pub(crate) const MAX_DEPTH: u32 = 128;

/// The most room, in bytes, that a count makes at once ([`capacity`]).
const MAX_ROOM: usize = 1 << 20;

/// The first bytes of `left`, those that follow a count, which `count` entries of `width` bytes each take,
/// or [`Corrupt`](AdbError::Corrupt) where it could not hold as many.
#[inline]
pub(super) fn room(count: u32, width: usize, left: &[u8]) -> AdbResult<&[u8]> {
    (count as usize)
        .checked_mul(width)
        .and_then(|len| left.get(..len))
        .ok_or_else(|| too_many(count, left.len()))
}

/// The refusal of a count of entries that `left` bytes could not hold.
#[cold]
#[inline(never)]
fn too_many(count: u32, left: usize) -> AdbError {
    AdbError::Corrupt(format!("{count} entries are announced where {left} bytes are left"))
}

/// The room to make at once for `count` elements of type `T`: no more than 1 MiB,
/// since an element may take far more in memory than the few bytes that announce it.
/// A collection of more elements grows as they come.
pub(crate) fn capacity<T>(count: usize) -> usize {
    count.min(MAX_ROOM / size_of::<T>().max(1))
}

/// The refusal to store a vnode that no read would reach, more than [`MAX_DEPTH`] steps below the root of its value.
#[cold]
#[inline(never)]
pub(crate) fn too_deep_to_store() -> AdbError {
    AdbError::CannotAccess(format!(
        "a vnode would stand more than {MAX_DEPTH} steps below the root of its value"
    ))
}

/// The refusal to read a vnode that stands more than [`MAX_DEPTH`] steps below the root of its value.
#[cold]
#[inline(never)]
pub(super) fn too_deep_to_read() -> AdbError {
    AdbError::Corrupt(format!(
        "a vnode stands more than {MAX_DEPTH} steps below the root of its value"
    ))
}

/// The refusal of an offset that does not lead to a vnode before the one that holds it.
#[cold]
#[inline(never)]
pub(super) fn leads_back() -> AdbError {
    AdbError::Corrupt("a vnode leads to one that does not stand before it".into())
}

/// The bytes that a walk may still read of those it is given, each of which it reads once.
/// Each step of the walk shares it with those below it.
pub(crate) struct Unread {
    /// How many are left.
    left: Cell<usize>,
}

impl Unread {
    /// A walk over `bytes` bytes, none of which it has read yet.
    pub(crate) fn new(bytes: usize) -> Self {
        Self {
            left: Cell::new(bytes),
        }
    }

    /// Reads `bytes` more of them, or fails with [`Corrupt`](AdbError::Corrupt) where fewer are left:
    /// several offsets then lead to the same ones.
    #[inline]
    pub(crate) fn take(&self, bytes: usize) -> AdbResult<()> {
        let left = self.left.get().checked_sub(bytes).ok_or_else(read_twice)?;
        self.left.set(left);

        Ok(())
    }

    /// Counts `bytes` more of them, those of a scalar, whose length is known only once it is read.
    /// Where fewer were left, none is any more, and the next vnode of the walk fails.
    #[inline]
    pub(super) fn spend(&self, bytes: usize) {
        self.left.set(self.left.get().saturating_sub(bytes));
    }
}

/// The refusal to read some bytes a second time in one walk.
#[cold]
#[inline(never)]
fn read_twice() -> AdbError {
    AdbError::Corrupt("several offsets lead to the same bytes".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::assert_matches;

    #[test]
    fn a_count_fits_the_bytes_that_could_hold_its_entries() {
        let left = [7; 15];

        assert!(room(0, 4, &[]).unwrap().is_empty());
        assert_eq!(room(3, 4, &left[..12]).unwrap(), &left[..12]);
        assert_eq!(room(3, 4, &left).unwrap(), &left[..12]);

        // One entry more than the bytes left, or more than any memory.
        for (count, left) in [(4, 15), (1, 3), (u32::MAX, 15)] {
            let refused = room(count, 4, &[7; 15][..left]);

            assert_matches!(refused, Err(AdbError::Corrupt(_)));
        }
    }

    #[test]
    fn a_count_makes_no_more_room_at_once_than_a_mebibyte() {
        assert_eq!(capacity::<u64>(10), 10);
        assert_eq!(capacity::<u64>(usize::MAX), MAX_ROOM / 8);

        // An element larger than the room makes none, and one with no size takes none.
        assert_eq!(capacity::<[u8; MAX_ROOM + 1]>(10), 0);
        assert_eq!(capacity::<()>(usize::MAX), MAX_ROOM);
    }

    #[test]
    fn a_walk_reads_no_more_bytes_than_it_is_given() {
        let unread = Unread::new(10);
        unread.take(4).unwrap();
        unread.take(0).unwrap();

        // Refused whole: the bytes left stay to be read.
        assert_matches!(unread.take(7), Err(AdbError::Corrupt(_)));
        unread.take(6).unwrap();
        assert_matches!(unread.take(1), Err(AdbError::Corrupt(_)));
    }

    #[test]
    fn a_scalar_longer_than_the_bytes_left_ends_a_walk() {
        let unread = Unread::new(10);
        unread.spend(4);
        unread.take(5).unwrap();

        // One byte is left, and it takes two.
        unread.spend(2);
        unread.take(0).unwrap();
        assert_matches!(unread.take(1), Err(AdbError::Corrupt(_)));
    }
}
