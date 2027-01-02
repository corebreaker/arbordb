//! [`Reader`] — a forward-only, bounds-checked cursor that decodes the byte layout
//! written by the [`putters`](super::putters) helpers. Every read validates its
//! length against the remaining buffer, so a truncated or malformed blob surfaces
//! as [`AdbError::Corrupt`] instead of a panic.

use super::{bounds::room, numbers::split_number};
use crate::error::{AdbError, AdbResult};

/// A forward-only cursor over a byte buffer used during decoding.
pub(crate) struct Reader<'a> {
    /// The bytes left to read.
    left: &'a [u8],
    /// How many bytes the buffer holds in all.
    len:  usize,
}

impl<'a> Reader<'a> {
    /// A cursor positioned at the start of `buf`.
    pub(crate) fn new(buf: &'a [u8]) -> Self {
        Self {
            left: buf,
            len:  buf.len(),
        }
    }

    /// Reads one byte.
    #[inline]
    pub(crate) fn u8(&mut self) -> AdbResult<u8> {
        self.array().map(u8::from_be_bytes)
    }

    /// Reads a `u32` big-endian.
    #[inline]
    pub(crate) fn u32(&mut self) -> AdbResult<u32> {
        self.array().map(u32::from_be_bytes)
    }

    /// Reads the count of the records that follow, each of which takes `width` bytes at least.
    /// One that the bytes left could not hold is [`Corrupt`](AdbError::Corrupt), before anything is sized by it.
    pub(crate) fn count(&mut self, width: usize) -> AdbResult<usize> {
        let count = self.u32()?;
        room(count, width, self.left)?;

        Ok(count as usize)
    }

    /// Reads a `u64` big-endian.
    #[inline]
    pub(crate) fn u64(&mut self) -> AdbResult<u64> {
        self.array().map(u64::from_be_bytes)
    }

    /// Reads a fixed-size array of `N` bytes.
    #[inline]
    pub(crate) fn array<const N: usize>(&mut self) -> AdbResult<[u8; N]> {
        let (read, left) = self.left.split_first_chunk().ok_or_else(ended)?;
        self.left = left;

        Ok(*read)
    }

    /// Reads a length-prefixed byte run written by [`super::put_bytes`].
    pub(crate) fn bytes(&mut self) -> AdbResult<&'a [u8]> {
        let len = self.u32()? as usize;

        self.run(len)
    }

    /// Reads a byte run behind its length, which takes one byte.
    #[inline]
    pub(crate) fn short_bytes(&mut self) -> AdbResult<&'a [u8]> {
        let len = self.u8()?;

        self.run(usize::from(len))
    }

    /// Reads a byte run behind its length, which takes `width` bytes, 1 to 4.
    #[inline(never)]
    pub(crate) fn bytes_behind(&mut self, width: usize) -> AdbResult<&'a [u8]> {
        let (len, left) = split_number(self.left, width).ok_or_else(ended)?;
        self.left = left;

        self.run(len as usize)
    }

    /// Reads the `len` bytes that come next.
    #[inline]
    fn run(&mut self, len: usize) -> AdbResult<&'a [u8]> {
        let (read, left) = self.left.split_at_checked(len).ok_or_else(ended)?;
        self.left = left;

        Ok(read)
    }

    /// The number of bytes consumed so far — the encoded length of what was read.
    pub(crate) fn position(&self) -> usize {
        self.len - self.left.len()
    }

    /// Whether every byte has been consumed (used by round-trip tests).
    #[cfg(test)]
    pub(crate) fn is_empty(&self) -> bool {
        self.left.is_empty()
    }
}

/// The refusal to read past the end of a buffer.
#[cold]
#[inline(never)]
fn ended() -> AdbError {
    AdbError::Corrupt("unexpected end of buffer while decoding".into())
}

#[cfg(test)]
mod tests {
    use std::assert_matches;

    use super::*;

    #[test]
    fn reading_past_the_end_is_an_error() {
        let mut r = Reader::new(&[1, 2]);

        assert_eq!(r.u8().unwrap(), 1);
        assert!(r.u32().is_err()); // only one byte remains
    }

    #[test]
    fn a_bogus_length_prefix_is_rejected() {
        // `bytes()` reads a u32 length then that many bytes; a huge length overruns.
        let mut r = Reader::new(&[0xFF, 0xFF, 0xFF, 0xFF, 0x00]);

        assert!(r.bytes().is_err());
    }

    #[test]
    fn a_count_that_the_bytes_left_could_not_hold_is_rejected() {
        // Two records, in five bytes.
        let records = [0, 0, 0, 2, 1, 2, 3, 4, 5];

        let mut r = Reader::new(&records);
        assert_eq!(r.count(2).unwrap(), 2);
        assert_eq!(r.position(), 4);

        for width in [3, usize::MAX] {
            let refused = Reader::new(&records).count(width);

            assert_matches!(refused, Err(AdbError::Corrupt(_)));
        }
    }
}
