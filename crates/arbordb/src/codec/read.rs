//! Bounded random-access reads over a byte blob, shared by the value and
//! directory codecs.

use std::cmp::Ordering;

use super::bounds::{room, Unread};
use crate::error::{AdbError, AdbResult};

/// Borrows `len` bytes of `blob` at `off`, or a [`Corrupt`](AdbError::Corrupt)
/// error if that range runs past the end.
#[inline]
pub(super) fn slice(blob: &[u8], off: usize, len: usize) -> AdbResult<&[u8]> {
    off.checked_add(len)
        .and_then(|end| blob.get(off..end))
        .ok_or_else(truncated)
}

/// The refusal to read past the end of a blob.
#[cold]
#[inline(never)]
pub(super) fn truncated() -> AdbError {
    AdbError::Corrupt("blob is truncated".into())
}

/// Reads a single byte at `off`.
#[inline]
pub(super) fn read_u8(blob: &[u8], off: usize) -> AdbResult<u8> {
    blob.get(off).copied().ok_or_else(truncated)
}

/// Reads a big-endian `u32` at `off`.
#[inline]
pub(super) fn read_u32(blob: &[u8], off: usize) -> AdbResult<u32> {
    let bytes = blob.get(off..).and_then(<[u8]>::first_chunk).ok_or_else(truncated)?;

    Ok(u32::from_be_bytes(*bytes))
}

/// Reads the table that stands at `off`: a count (`u32`), then as many entries of `N` bytes each,
/// or a [`Corrupt`](AdbError::Corrupt) error if the end of `blob` leaves no room for them.
#[inline]
pub(super) fn read_table<const N: usize>(blob: &[u8], off: usize) -> AdbResult<&[[u8; N]]> {
    let (count, left) = blob
        .get(off..)
        .and_then(<[u8]>::split_first_chunk)
        .ok_or_else(truncated)?;

    Ok(room(u32::from_be_bytes(*count), N, left)?.as_chunks().0)
}

/// Borrows the raw bytes of the name that `entry`, an entry of a table of `blob`, begins with:
/// its offset (`u32`), then its length (`u32`).
#[inline]
pub(super) fn read_name<'a>(blob: &'a [u8], entry: &[u8]) -> AdbResult<&'a [u8]> {
    slice(blob, read_u32(entry, 0)? as usize, read_u32(entry, 4)? as usize)
}

/// [`read_name`], as text, on a walk over every name of a table, which takes its bytes out of `unread`.
#[inline]
pub(super) fn walk_name<'a>(blob: &'a [u8], entry: &[u8], unread: &Unread) -> AdbResult<&'a str> {
    let name = read_name(blob, entry)?;
    unread.take(name.len())?;

    text(name)
}

/// The text that `name`, the bytes of a name, holds.
#[inline]
pub(super) fn text(name: &[u8]) -> AdbResult<&str> {
    std::str::from_utf8(name).map_err(|_| AdbError::Corrupt("invalid utf-8 in a name".into()))
}

/// The entry of `table`, a name-sorted table of `blob`, whose name is `name`, or `None` if it has none.
/// Found by binary search.
#[inline]
pub(super) fn find<'a, const N: usize>(
    blob: &[u8],
    mut table: &'a [[u8; N]],
    name: &str,
) -> AdbResult<Option<&'a [u8; N]>> {
    loop {
        let middle = table.len() / 2;
        let Some(entry) = table.get(middle) else {
            return Ok(None);
        };

        // Compare the raw name bytes: the table is byte-sorted and names were
        // validated as UTF-8 at write time, so skipping the per-comparison
        // `from_utf8` check is both correct and faster.
        match read_name(blob, entry)?.cmp(name.as_bytes()) {
            Ordering::Less => table = &table[middle + 1..],
            Ordering::Greater => table = &table[..middle],
            Ordering::Equal => return Ok(Some(entry)),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::assert_matches;

    use super::*;

    #[test]
    fn a_table_has_as_many_entries_as_its_count_or_is_corrupt() {
        // Between two bytes that are none of it: a count of two, then two entries of three bytes.
        let blob = [9, 0, 0, 0, 2, 1, 2, 3, 4, 5, 6, 9];

        assert_eq!(read_table::<3>(&blob, 1).unwrap(), &[[1, 2, 3], [4, 5, 6]]);
        assert!(read_table::<3>(&[0; 4], 0).unwrap().is_empty());

        // One byte short of the last entry, no byte at all for them, a count cut short, and none.
        for (blob, off) in [
            (&blob[..10], 1),
            (&blob[..5], 1),
            (&blob[..4], 1),
            (&blob[..], blob.len()),
            (&blob[..], usize::MAX),
        ] {
            let refused = read_table::<3>(blob, off);

            assert_matches!(refused, Err(AdbError::Corrupt(_)));
        }
    }

    #[test]
    fn a_name_is_text_that_lies_in_its_blob_or_is_corrupt() {
        let blob = b"name\xFF";
        let entry = |off: u32, len: u32| [off.to_be_bytes(), len.to_be_bytes()].concat();
        let unread = Unread::new(blob.len());

        assert_eq!(read_name(blob, &entry(1, 2)).unwrap(), b"am");
        assert_eq!(walk_name(blob, &entry(0, 4), &unread).unwrap(), "name");

        for entry in [entry(0, 6), entry(6, 0), entry(u32::MAX, u32::MAX)] {
            let refused = read_name(blob, &entry);

            assert_matches!(refused, Err(AdbError::Corrupt(_)));
        }

        // The last byte is no text, and a walk that has read them all reads none again.
        for entry in [entry(4, 1), entry(0, 1)] {
            let refused = walk_name(blob, &entry, &unread);

            assert_matches!(refused, Err(AdbError::Corrupt(_)));
        }
    }
}
