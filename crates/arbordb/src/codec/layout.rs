//! The layout of a value blob, shared by its [writer](super::encoder) and its [readers](super::archived).

/// The value-blob format version, recorded in the header's first byte.
pub(super) const FORMAT_VERSION: u8 = 1;

/// The header length: `version` (1 byte) + root offset (`u32`, 4 bytes).
pub(super) const HEADER_LEN: usize = 5;

/// The discriminant of a leaf vnode, its first byte, followed by the encoding of its scalar.
pub(super) const LEAF: u8 = 0;

/// The discriminant of a list vnode, its first byte, followed by its table: a count (`u32`), then as many [`Element`]s.
pub(super) const LIST: u8 = 1;

/// The discriminant of an object vnode, its first byte, followed by its table: a count (`u32`), then as many
/// [`Field`]s.
pub(super) const NODE: u8 = 2;

/// What a container holds before the entries of its table: its discriminant and the count (`u32`).
pub(super) const CONTAINER_LEN: usize = 1 + 4;

/// An entry of the table of a list: the offset of an element (`u32`).
pub(super) type Element = [u8; 4];

/// An entry of the table of an object: the offset (`u32`) and the length (`u32`) of a name,
/// then the offset of the field's vnode (`u32`).
pub(super) type Field = [u8; 4 + 4 + 4];
