//! The layout of a value blob, shared by its [writer](super::encoder) and its [readers](super::archived).
//!
//! It has two versions ([`Layout`]), and a blob is written whole in one of them. No discriminant of a vnode belongs
//! to both, so that a read which goes down a value tells by each vnode alone how to read it.

/// The version of the layout of a value, which the first byte of its blob records.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Layout {
    /// That of ArborDb 1.0: each object holds the names of its own fields, and each number takes 4 bytes.
    V1,
    /// The objects of a value that have the same fields share one list of them, which may borrow its names from others.
    /// Each number takes 1 to 4 bytes, as few as it needs.
    V2,
}

impl Layout {
    /// Each version, for the tests of what reads, or writes, them all.
    pub(crate) const ALL: [Self; 2] = [Self::V1, Self::V2];
    /// The newest version: that of a value which no database stores.
    #[cfg(any(feature = "serde", test))]
    pub(crate) const NEWEST: Self = Self::V2;

    /// The byte that records this version.
    pub(super) fn version(self) -> u8 {
        match self {
            Self::V1 => 1,
            Self::V2 => 2,
        }
    }

    /// Whether `version`, the first byte of a blob, is that of a layout which this release reads.
    #[inline]
    pub(super) fn is_known(version: u8) -> bool {
        matches!(version, 1 | 2)
    }
}

/// The header length: `version` (1 byte) + root offset (`u32`, 4 bytes), in both versions.
pub(super) const HEADER_LEN: usize = 5;

/// Version 1: the discriminant of a leaf vnode, its first byte, followed by the encoding of its scalar.
pub(super) const LEAF: u8 = 0;

/// Version 1: the discriminant of a list vnode, its first byte, followed by its table: a count (`u32`),
/// then as many [`Element`]s.
pub(super) const LIST: u8 = 1;

/// Version 1: the discriminant of an object vnode, its first byte, followed by its table: a count (`u32`),
/// then as many [`Field`]s.
pub(super) const NODE: u8 = 2;

/// Version 1: what a container holds before the entries of its table: its discriminant and the count (`u32`).
pub(super) const CONTAINER_LEN: usize = 1 + 4;

/// Version 1: an entry of the table of a list: the offset of an element (`u32`).
pub(super) type Element = [u8; 4];

/// Version 1: an entry of the table of an object: the offset (`u32`) and the length (`u32`) of a name,
/// then the offset of the field's vnode (`u32`).
pub(super) type Field = [u8; 4 + 4 + 4];

/// Version 2: the first discriminant of a list, whose low bits tell its [`Widths`].
/// Its count follows, then how far before the list each of its elements stands.
pub(super) const SHORT_LIST: u8 = 0x10;

/// Version 2: the last discriminant of a list.
pub(super) const SHORT_LIST_LAST: u8 = SHORT_LIST | Widths::BITS;

/// Version 2: the first discriminant of an object, whose low bits tell its [`Widths`].
/// The offset of its [list of fields](super::fields) follows, which is no vnode, and stands apart,
/// then how far before the object the vnode of each field stands, in the order of the names.
pub(super) const SHORT_OBJECT: u8 = 0x20;

/// Version 2: the last discriminant of an object.
pub(super) const SHORT_OBJECT_LAST: u8 = SHORT_OBJECT | Widths::BITS;

/// Version 2: the bit that tells a leaf. The others, in the same byte, are the tag of its scalar,
/// whose encoding goes on from there.
pub(super) const SHORT_LEAF: u8 = 0x80;

/// How many bytes the numbers of a container of version 2 take: 1 to 4.
/// The low bits of its discriminant tell them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Widths {
    /// Those of the number that comes first: a count, or where a list of fields stands.
    pub(super) head: usize,
    /// Those of each of the numbers that follow it.
    pub(super) each: usize,
}

impl Widths {
    /// The bits of the discriminant that tell them.
    pub(super) const BITS: u8 = 0x0F;

    /// Those that `tag`, the discriminant of a container, tells.
    #[inline]
    pub(super) fn told_by(tag: u8) -> Self {
        Self {
            head: usize::from(tag >> 2 & 3) + 1,
            each: usize::from(tag & 3) + 1,
        }
    }

    /// The bits that tell them.
    #[inline]
    pub(super) fn bits(self) -> u8 {
        ((self.head - 1) << 2 | (self.each - 1)) as u8
    }
}
