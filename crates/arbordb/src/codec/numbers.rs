//! The numbers of a value of [version 2](super::layout::Layout::V2): how many vnodes a container holds,
//! and where a vnode, a name or a list of fields stands.
//!
//! Each takes 1 to 4 bytes, big-endian: as few as the largest of its run needs, which all those of the run take.
//!
//! Each read goes by the width through a branch of its own. The processor foresees it, since the numbers of a value
//! most often take few widths, where a shift by the width would have each read wait for the one before it.

use super::{bounds::room, read::truncated};
use crate::error::AdbResult;

/// How many bytes `number` takes: 1 to 4.
#[inline]
pub(super) fn width_of(number: u32) -> usize {
    size_of::<u32>() - (number.leading_zeros() as usize / 8).min(size_of::<u32>() - 1)
}

/// The last three bytes of `number`.
#[inline]
fn three_bytes(number: u32) -> [u8; 3] {
    let [_, high, middle, low] = number.to_be_bytes();

    [high, middle, low]
}

/// Appends `number`, in `width` bytes.
#[inline]
pub(super) fn put_number(buf: &mut Vec<u8>, number: u32, width: usize) {
    // One copy for each width, of a length that the compiler knows.
    match width {
        1 => buf.push(number as u8),
        2 => buf.extend_from_slice(&(number as u16).to_be_bytes()),
        3 => buf.extend_from_slice(&three_bytes(number)),
        _ => buf.extend_from_slice(&number.to_be_bytes()),
    }
}

/// Appends each of `numbers`, in `width` bytes.
#[inline]
pub(super) fn put_numbers(buf: &mut Vec<u8>, width: usize, numbers: impl Iterator<Item = u32>) {
    match width {
        1 => buf.extend(numbers.map(|number| number as u8)),
        2 => buf.extend(numbers.flat_map(|number| (number as u16).to_be_bytes())),
        3 => buf.extend(numbers.flat_map(three_bytes)),
        _ => buf.extend(numbers.flat_map(u32::to_be_bytes)),
    }
}

/// The number of `width` bytes that `bytes` begin with, and what follows it, if they are as many.
#[inline(always)]
pub(super) fn split_number(bytes: &[u8], width: usize) -> Option<(u32, &[u8])> {
    if width == 1 {
        let (number, left) = bytes.split_first()?;

        Some((u32::from(*number), left))
    } else if width == 2 {
        let (number, left) = bytes.split_first_chunk()?;

        Some((u32::from(u16::from_be_bytes(*number)), left))
    } else {
        split_wide_number(bytes, width)
    }
}

/// [`split_number`], for one of 3 or 4 bytes: apart, since four branches in a row would become a table of jumps.
#[inline(never)]
fn split_wide_number(bytes: &[u8], width: usize) -> Option<(u32, &[u8])> {
    if width == 3 {
        let ([high, middle, low], left) = bytes.split_first_chunk()?;

        Some((u32::from_be_bytes([0, *high, *middle, *low]), left))
    } else {
        let (number, left) = bytes.split_first_chunk()?;

        Some((u32::from_be_bytes(*number), left))
    }
}

/// The number at `index` of the run that `bytes` begin with, each of which takes `width` bytes,
/// if they hold as many.
#[inline(always)]
pub(super) fn number_at(bytes: &[u8], width: usize, index: usize) -> Option<u32> {
    if width == 1 {
        bytes.get(index).map(|number| u32::from(*number))
    } else if width == 2 {
        let (numbers, _) = bytes.as_chunks();

        numbers.get(index).map(|number| u32::from(u16::from_be_bytes(*number)))
    } else if width == 3 {
        // Read with the byte that follows it, unless the blob ends there.
        let bytes = bytes.get(index.checked_mul(3)?..)?;
        match bytes.first_chunk() {
            Some(word) => Some(u32::from_be_bytes(*word) >> 8),
            None => last_of_three(bytes),
        }
    } else {
        let (numbers, _) = bytes.as_chunks();

        numbers.get(index).map(|number| u32::from_be_bytes(*number))
    }
}

/// The number of three bytes that `bytes` are, those that end a blob.
#[cold]
#[inline(never)]
fn last_of_three(bytes: &[u8]) -> Option<u32> {
    let [high, middle, low] = *bytes.first_chunk()?;

    Some(u32::from_be_bytes([0, high, middle, low]))
}

/// A run of numbers, which a walk goes through from the first on.
///
/// Each of them is read with the bytes before it, four in all, out of which it keeps its own:
/// so a walk has no branch on their width.
#[derive(Clone, Copy)]
pub(super) struct Numbers<'a> {
    /// What is left of them, from the four bytes that end with the next one up to the end of the last one.
    bytes:  &'a [u8],
    /// How many bytes further each of them stands than the one before it.
    stride: u32,
    /// The bits of the four bytes that are its own.
    mask:   u32,
}

impl<'a> Numbers<'a> {
    /// The run of no number.
    pub(super) const NONE: Self = Self {
        bytes:  &[],
        stride: 1,
        mask:   0,
    };

    /// The run of `count` numbers of `width` bytes that `left`, the end of `blob`, begins with,
    /// or [`Corrupt`](crate::AdbError::Corrupt) where it could not hold as many.
    #[inline]
    pub(super) fn read(blob: &'a [u8], left: &[u8], count: u32, width: usize) -> AdbResult<Self> {
        let len = room(count, width, left)?.len();
        let at = blob.len() - left.len();

        // No number stands so close to the start of a blob that these bytes would begin before it:
        // its header takes more.
        let bytes = (at + width)
            .checked_sub(size_of::<u32>())
            .and_then(|start| blob.get(start..at + len))
            .ok_or_else(truncated)?;

        Ok(Self {
            bytes,
            stride: width as u32,
            mask: u32::MAX >> (u32::BITS - 8 * width as u32),
        })
    }

    /// The numbers of four bytes that stand at `at` in each entry of `table`.
    #[inline]
    pub(super) fn of_entries<const N: usize>(table: &'a [[u8; N]], at: usize) -> Self {
        Self {
            bytes:  table.as_flattened().get(at..).unwrap_or_default(),
            stride: N as u32,
            mask:   u32::MAX,
        }
    }
}

impl Iterator for Numbers<'_> {
    type Item = u32;

    #[inline(always)]
    fn next(&mut self) -> Option<u32> {
        let word = self.bytes.first_chunk()?;
        self.bytes = self.bytes.get(self.stride as usize..).unwrap_or_default();

        Some(u32::from_be_bytes(*word) & self.mask)
    }
}

#[cfg(test)]
mod tests {
    use std::assert_matches;

    use super::*;
    use crate::{codec::layout::HEADER_LEN, error::AdbError};

    /// The largest number of each width, from one byte on.
    const LARGEST: [u32; 4] = [0xFF, 0xFFFF, 0xFF_FFFF, u32::MAX];

    /// A few numbers of each width, which goes with them.
    fn numbers() -> impl Iterator<Item = (usize, [u32; 4])> {
        (1..)
            .zip(LARGEST)
            .map(|(width, largest)| (width, [0, 1, largest / 3, largest]))
    }

    #[test]
    fn a_number_takes_as_few_bytes_as_it_needs() {
        assert_eq!(width_of(0), 1);

        for (width, largest) in (1..).zip(LARGEST) {
            assert_eq!(width_of(largest), width);

            if let Some(next) = largest.checked_add(1) {
                assert_eq!(width_of(next), width + 1);
            }
        }
    }

    #[test]
    fn a_number_reads_back_from_the_bytes_that_it_was_written_in() {
        for (width, numbers) in numbers() {
            for number in numbers {
                let mut buf = Vec::new();
                put_number(&mut buf, number, width);
                assert_eq!(buf.len(), width);

                // One byte short of it.
                assert_eq!(split_number(&buf[1..], width), None);

                buf.push(7);
                assert_eq!(split_number(&buf, width), Some((number, &[7][..])));
            }
        }
    }

    #[test]
    fn the_numbers_of_a_run_read_back_one_by_one_and_all_in_a_row() {
        for (width, run) in numbers() {
            let mut blob = vec![0xEE; HEADER_LEN];
            put_numbers(&mut blob, width, run.into_iter());
            assert_eq!(blob.len(), HEADER_LEN + run.len() * width);

            // Whether the blob ends with them or not.
            let longer = [&blob[..], b"more"].concat();
            for blob in [&blob, &longer] {
                let left = &blob[HEADER_LEN..];
                for (index, number) in run.into_iter().enumerate() {
                    assert_eq!(number_at(left, width, index), Some(number));
                }

                let read = Numbers::read(blob, left, run.len() as u32, width).unwrap();
                assert_eq!(read.collect::<Vec<_>>(), run);
            }

            // One more than they are, and one so far that its place would be found again among them.
            let left = &blob[HEADER_LEN..];
            for index in [run.len(), usize::MAX / 3 + 1, usize::MAX] {
                assert_eq!(number_at(left, width, index), None);
            }
            assert_matches!(
                Numbers::read(&blob, left, run.len() as u32 + 1, width).map(drop),
                Err(AdbError::Corrupt(_))
            );
        }
    }

    #[test]
    fn a_run_holds_no_number_where_none_was_written() {
        let blob = [0xEE; HEADER_LEN];

        for width in 1..=4 {
            assert_eq!(Numbers::read(&blob, &[], 0, width).unwrap().next(), None);
        }
        assert_eq!(Numbers::NONE.clone().next(), None);
    }

    #[test]
    fn the_numbers_of_a_table_stand_at_the_same_place_in_each_of_its_entries() {
        let table = [[0, 0, 0, 1, 0, 0, 0, 2], [0, 0, 0, 3, 0, 0, 0, 4]];

        assert_eq!(Numbers::of_entries(&table, 0).collect::<Vec<_>>(), [1, 3]);
        assert_eq!(Numbers::of_entries(&table, 4).collect::<Vec<_>>(), [2, 4]);
        assert_eq!(Numbers::of_entries::<8>(&[], 4).next(), None);
    }
}
