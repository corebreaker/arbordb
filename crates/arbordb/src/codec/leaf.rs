//! The leaves of a value blob: a scalar, behind what tells a leaf from a container.
//!
//! In version 1, a leaf begins with a byte of its own, and the encoding of its scalar follows.
//! In version 2, a bit of the tag of the scalar tells the leaf,
//! and the length of a text, or of bytes, takes as few bytes as it needs.

use super::{
    layout::{LEAF, SHORT_LEAF},
    numbers::{put_number, width_of},
    Layout,
    Reader,
};

use crate::{data::Scalar, error::AdbResult};

/// A leaf, whose scalar is left to decode.
pub(crate) struct ArchivedLeaf<'a> {
    /// The tag of the scalar.
    tag:  u8,
    /// What follows the first byte of the leaf, read up to the tag of the scalar, that one included.
    body: Reader<'a>,
}

impl<'a> ArchivedLeaf<'a> {
    /// The leaf whose first byte is `first`, and which goes on with `body`, or `None` where `first` begins a container.
    #[inline]
    pub(super) fn read(first: u8, body: &'a [u8]) -> AdbResult<Option<Self>> {
        let mut body = Reader::new(body);
        let tag = match first {
            SHORT_LEAF.. => first & !SHORT_LEAF,
            LEAF => body.u8()?,
            _ => return Ok(None),
        };

        Ok(Some(Self {
            tag,
            body,
        }))
    }

    /// Its scalar, for which a text, or bytes, are copied.
    #[inline]
    pub(crate) fn scalar(&mut self) -> AdbResult<Scalar> {
        Scalar::decode(self.tag, &mut self.body)
    }

    /// Whether it holds [`Null`](Scalar::Null).
    #[cfg(feature = "serde")]
    pub(super) fn is_null(&self) -> bool {
        Scalar::is_null_tag(self.tag)
    }

    /// How many bytes of the leaf were read past its first one: all of them, once its scalar is.
    #[inline]
    pub(crate) fn taken(&self) -> usize {
        self.body.position()
    }
}

/// Appends the leaf that holds `scalar`.
#[inline]
pub(crate) fn put_leaf(buf: &mut Vec<u8>, layout: Layout, scalar: &Scalar) {
    match layout {
        Layout::V1 => {
            buf.push(LEAF);
            scalar.encode(buf);
        }
        Layout::V2 => match scalar {
            Scalar::Str(text) => put_text_leaf(buf, layout, text),
            Scalar::Bytes(bytes) => put_bytes_leaf(buf, layout, bytes),
            _ => {
                let at = buf.len();
                scalar.encode(buf);
                buf[at] |= SHORT_LEAF;
            }
        },
    }
}

/// Appends the leaf that holds `text`, as [`put_leaf`] does for a [`Scalar::Str`].
#[inline]
pub(super) fn put_text_leaf(buf: &mut Vec<u8>, layout: Layout, text: &str) {
    match layout {
        Layout::V1 => {
            buf.push(LEAF);
            Scalar::encode_text(buf, text);
        }
        Layout::V2 => put_run(buf, Scalar::short_text_tag, text.as_bytes()),
    }
}

/// Appends the leaf that holds `bytes`, as [`put_leaf`] does for a [`Scalar::Bytes`].
#[inline]
pub(super) fn put_bytes_leaf(buf: &mut Vec<u8>, layout: Layout, bytes: &[u8]) {
    match layout {
        Layout::V1 => {
            buf.push(LEAF);
            Scalar::encode_bytes(buf, bytes);
        }
        Layout::V2 => put_run(buf, Scalar::short_bytes_tag, bytes),
    }
}

/// Appends a leaf of version 2 that holds `run`, a text or bytes, whose length follows the tag
/// that `tag` tells for its width.
#[inline]
fn put_run(buf: &mut Vec<u8>, tag: impl FnOnce(usize) -> u8, run: &[u8]) {
    let len = run.len() as u32;
    let width = width_of(len);

    buf.push(SHORT_LEAF | tag(width));
    put_number(buf, len, width);
    buf.extend_from_slice(run);
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A leaf that holds `scalar`, laid out as `layout`.
    fn leaf(layout: Layout, scalar: &Scalar) -> Vec<u8> {
        let mut buf = Vec::new();
        put_leaf(&mut buf, layout, scalar);

        buf
    }

    /// The scalar of the leaf that `bytes` are, all of them.
    #[track_caller]
    fn read(bytes: &[u8]) -> Scalar {
        let mut leaf = ArchivedLeaf::read(bytes[0], &bytes[1..]).unwrap().unwrap();
        let scalar = leaf.scalar().unwrap();
        assert_eq!(leaf.taken(), bytes.len() - 1);

        scalar
    }

    #[test]
    fn a_leaf_takes_fewer_bytes_in_version_2() {
        let text = |len| Scalar::Str("x".repeat(len));
        let bytes = |len| Scalar::Bytes(vec![7; len]);

        // How many bytes each of them takes in version 1, then in version 2, and the first ones of the latter,
        // which the values that are stored hold: they must never change.
        for (scalar, first, second, head) in [
            (Scalar::Null, 2, 1, &[0x80][..]),
            (Scalar::Bool(true), 3, 2, &[0x81, 1]),
            (Scalar::I64(-2), 10, 9, &[0x85, 255, 255, 255, 255, 255, 255, 255, 254]),
            (text(0), 6, 2, &[0xA4, 0]),
            (text(255), 261, 257, &[0xA4, 255, b'x']),
            (text(256), 262, 259, &[0xA5, 1, 0, b'x']),
            (text(65_536), 65_542, 65_540, &[0xA6, 1, 0, 0, b'x']),
            (text(1 << 24), (1 << 24) + 6, (1 << 24) + 5, &[0xA7, 1, 0, 0, 0, b'x']),
            (bytes(0), 6, 2, &[0xA8, 0]),
            (bytes(255), 261, 257, &[0xA8, 255, 7]),
            (bytes(65_535), 65_541, 65_538, &[0xA9, 255, 255, 7]),
            (bytes(65_536), 65_542, 65_540, &[0xAA, 1, 0, 0, 7]),
            (bytes(1 << 24), (1 << 24) + 6, (1 << 24) + 5, &[0xAB, 1, 0, 0, 0, 7]),
        ] {
            for (layout, len) in [(Layout::V1, first), (Layout::V2, second)] {
                let stored = leaf(layout, &scalar);

                assert_eq!(stored.len(), len, "{layout:?}");
                assert!(read(&stored) == scalar, "{layout:?}, {len} bytes");
            }

            assert!(leaf(Layout::V2, &scalar).starts_with(head), "{head:?}");
        }
    }

    #[test]
    fn a_tag_tells_the_same_scalar_in_both_versions_or_none() {
        // A later release may give a tag that no scalar has to a new one: this one must not take it for another.
        let body = [1; 64];
        let mut scalars = 0;

        for tag in 0..SHORT_LEAF {
            // As its bytes, which tell a NaN as well.
            let held = |first, body: &[u8]| {
                let scalar = ArchivedLeaf::read(first, body).unwrap().unwrap().scalar();

                scalar.ok().map(|scalar| leaf(Layout::V1, &scalar))
            };
            let long = held(LEAF, &[&[tag], &body[..]].concat());

            assert_eq!(held(SHORT_LEAF | tag, &body), long, "{tag}");
            scalars += u8::from(long.is_some());
        }

        assert!((1..SHORT_LEAF / 2).contains(&scalars), "{scalars}");
    }

    #[test]
    fn a_text_is_the_same_leaf_whether_a_scalar_holds_it_or_not() {
        for layout in Layout::ALL {
            let (mut text, mut bytes) = (Vec::new(), Vec::new());
            put_text_leaf(&mut text, layout, "text");
            put_bytes_leaf(&mut bytes, layout, b"text");

            assert_eq!(text, leaf(layout, &Scalar::Str(String::from("text"))));
            assert_eq!(bytes, leaf(layout, &Scalar::Bytes(b"text".to_vec())));
        }
    }
}
