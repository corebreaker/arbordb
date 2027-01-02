//! What bounds a read, whatever the bytes that it is given.
//!
//! An entry may hold any bytes: the engine checks none of them on an ordinary open, and a file may come from anyone.
//! A read so trusts none of them, and ends with a value or an error, never with the process:
//!
//! - a **count** sizes nothing until the bytes that follow it could hold that many entries ([`room`]), and makes no
//!   more room at once than [`capacity`] allows;
//! - an **offset** leads from a vnode to one that stands before it, as the encoder lays them out, children first, and
//!   to none that stands deeper than the database takes a value ([`Depth`](super::Depth)): each walk down a value so
//!   ends, within the stack that the application gives its threads;
//! - a walk over a whole value reads each byte of its blob **once** ([`Unread`]): where two offsets led to one vnode, a
//!   few hundred bytes would otherwise make a value of any size;
//! - the **names** alone are read several times, once for each object that shares them, but take at most [`NAME_TIMES`]
//!   times the bytes of the blob: the encoder shares none past that.

use std::{
    cell::{Cell, OnceCell},
    ptr,
};

use super::{
    fields::FieldList,
    numbers::Numbers,
    read::{slice, text},
};

use crate::error::{AdbError, AdbResult};

/// The most room, in bytes, that a count makes at once ([`capacity`]).
const MAX_ROOM: usize = 1 << 20;

/// How many times the bytes of its blob the names of a value take at most,
/// each of them counted for each object that has it.
///
/// In a value of version 2, objects share their names, so that a few bytes could make any number of long ones.
/// The names of a struct seldom take as many bytes as the values of its fields: no usual value comes near the bound.
///
/// It must never decrease: a walk would refuse values that are stored.
pub(super) const NAME_TIMES: u64 = 16;

/// How many names a walk remembers, of those that lists borrow.
const KNOWN: usize = 64;

/// How many bytes the names of a value take at most, where its blob takes `bytes` ([`NAME_TIMES`]).
/// Those of a large one may take more than a `usize` of 32 bits holds.
#[inline]
pub(super) fn names_room(bytes: usize) -> u64 {
    (bytes as u64).saturating_mul(NAME_TIMES)
}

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

/// The refusal of an offset that does not lead to a vnode before the one that holds it.
#[cold]
#[inline(never)]
pub(super) fn leads_back() -> AdbError {
    AdbError::Corrupt("a vnode leads to one that does not stand before it".into())
}

/// The bytes that a walk may still read of those it is given, each of which it reads once.
/// Each step of the walk shares it with those below it.
pub(crate) struct Unread<'a> {
    /// How many are left.
    left:            Cell<usize>,
    /// How many bytes the names that objects share may still take.
    names:           Cell<u64>,
    /// The last list of fields that the walk read, of those that hold their own names:
    /// most often, that of the next object too.
    pub(super) last: LastList<'a>,
    /// Whether the walk read a list that borrows its names.
    borrows:         Cell<bool>,
    /// Some of the names that such lists borrow, each in the place that its offset tells,
    /// once the walk read two of them: known to be texts, they are checked once for all these lists.
    known:           OnceCell<Box<[Cell<&'a str>; KNOWN]>>,
}

/// A list of fields that holds its own names, which a walk reads once for all the objects that share it.
///
/// Its parts are apart, each of which an object takes in a register: taken all at once, they would go through memory,
/// in pieces that are not those they were written in, which takes longer than all the rest of what opens the object.
pub(super) struct LastList<'a> {
    /// Where it stands in the blob, or 0 as long as the walk read none: the header of the blob stands there.
    pub(super) at:    Cell<u32>,
    /// How many fields it has.
    pub(super) count: Cell<u32>,
    /// Where each of its names ends in the text that they make.
    pub(super) ends:  Cell<Numbers<'a>>,
    /// That text.
    pub(super) text:  Cell<&'a str>,
}

impl<'a> Unread<'a> {
    /// A walk over `bytes` bytes, none of which it has read yet.
    pub(crate) fn new(bytes: usize) -> Self {
        Self {
            left:    Cell::new(bytes),
            names:   Cell::new(names_room(bytes)),
            last:    LastList {
                at:    Cell::new(0),
                count: Cell::new(0),
                ends:  Cell::new(Numbers::NONE),
                text:  Cell::new(""),
            },
            borrows: Cell::new(false),
            known:   OnceCell::new(),
        }
    }

    /// Reads the names of an object whose list borrows them, which take as many bytes as `lens` tell.
    #[inline]
    pub(super) fn take_borrowed(&self, lens: &[u8]) -> AdbResult<()> {
        if self.borrows.replace(true) {
            self.known.get_or_init(|| Box::new([const { Cell::new("") }; KNOWN]));
        }

        self.take_name(lens.iter().map(|len| u64::from(*len)).sum())
    }

    /// The name of `len` bytes that stands at `at` in `blob`, the one that the walk goes over, apart from the list
    /// that borrows it.
    #[inline]
    pub(super) fn name_apart(&self, blob: &'a [u8], at: u32, len: usize) -> AdbResult<&'a str> {
        let name = slice(blob, at as usize, len)?;
        let Some(known) = self.known.get() else {
            return text(name);
        };

        let place = &known[at as usize % KNOWN];
        if ptr::eq(place.get().as_bytes(), name) {
            return Ok(place.get());
        }

        let name = text(name)?;
        place.set(name);

        Ok(name)
    }

    /// Reads `list`, which stands at `at` in `blob`, the one that the walk goes over, and holds its own names:
    /// where each of them ends in the text that they make, and that text. It is remembered for the next objects.
    #[inline]
    pub(super) fn remember(&self, blob: &'a [u8], at: u32, list: FieldList<'a>) -> AdbResult<(Numbers<'a>, &'a str)> {
        let (ends, text) = list.own(blob)?;
        self.last.at.set(at);
        self.last.count.set(list.count);
        self.last.ends.set(ends);
        self.last.text.set(text);

        Ok((ends, text))
    }

    /// How many are left.
    pub(crate) fn left(&self) -> usize {
        self.left.get()
    }

    /// Reads `bytes` more of them, or fails with [`Corrupt`](AdbError::Corrupt) where fewer are left:
    /// several offsets then lead to the same ones.
    #[inline]
    pub(crate) fn take(&self, bytes: usize) -> AdbResult<()> {
        let left = self.left.get().checked_sub(bytes).ok_or_else(read_twice)?;
        self.left.set(left);

        Ok(())
    }

    /// Reads a name of `bytes` bytes, which several objects may share, or fails with
    /// [`Corrupt`](AdbError::Corrupt) where the names would take more bytes than any encoder has them take.
    /// Those that one object borrows may take more than a `usize` of 32 bits holds.
    #[inline]
    pub(super) fn take_name(&self, bytes: u64) -> AdbResult<()> {
        let left = self.names.get().checked_sub(bytes).ok_or_else(read_twice)?;
        self.names.set(left);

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
pub(super) fn read_twice() -> AdbError {
    AdbError::Corrupt("several offsets lead to the same bytes".into())
}

#[cfg(test)]
mod tests {
    use std::assert_matches;

    use super::*;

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
    fn a_walk_reads_names_up_to_a_bound_of_their_own() {
        let unread = Unread::new(10);
        unread.take_name(10 * 16 - 7).unwrap();

        // Refused whole, as the bytes of the vnodes are, which the names do not count among.
        assert_matches!(unread.take_name(8), Err(AdbError::Corrupt(_)));
        assert_matches!(unread.take_borrowed(&[4, 4]), Err(AdbError::Corrupt(_)));
        unread.take_borrowed(&[3, 0, 4]).unwrap();
        assert_matches!(unread.take_name(1), Err(AdbError::Corrupt(_)));
        unread.take(10).unwrap();

        // Nor do they pass for 254 bytes where they take as many more than 32 bits count.
        let lens = vec![u8::MAX; (u32::MAX / u32::from(u8::MAX)) as usize + 1];
        assert_matches!(Unread::new(100).take_borrowed(&lens), Err(AdbError::Corrupt(_)));
    }

    #[test]
    fn a_name_that_lists_borrow_is_read_whole_whether_the_walk_remembers_it_or_not() {
        let blob: Vec<u8> = (0..200).map(|n| b'a' + n % 26).collect();
        let unread = Unread::new(blob.len());

        // The walk remembers none as it reads the first list, then some of them.
        for remembers in [false, true, true] {
            unread.take_borrowed(&[1]).unwrap();
            assert_eq!(unread.known.get().is_some(), remembers);

            // Several names in one place, and others that begin where one stands already, longer or shorter.
            for (at, len) in [
                (5, 3),
                (5, 3),
                (5 + KNOWN, 3),
                (5, 3),
                (5, 2),
                (5, 0),
                (5, 4),
                (5 + 2 * KNOWN, 4),
            ] {
                let name = unread.name_apart(&blob, at as u32, len).unwrap();

                assert_eq!(name.as_bytes(), &blob[at..at + len], "{len} bytes at {at}");
            }

            for (at, len) in [(199, 2), (201, 0), (u32::MAX, 1)] {
                assert_matches!(unread.name_apart(&blob, at, len), Err(AdbError::Corrupt(_)));
            }
        }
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
