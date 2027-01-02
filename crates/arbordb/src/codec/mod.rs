//! The value codec: low-level byte helpers plus ArborDb's own zero-copy value
//! format (see [`archived`]) and directory format (see [`dir`]).
//!
//! Multi-byte integers are written big-endian. Variable-length byte runs are
//! length-prefixed so the low-level encoders are self-delimiting.
//!
//! Whatever the bytes that it is given, a read ends with a value or an error (see [`bounds`]).

mod archived;
mod blob;
mod bounds;
mod depth;
mod dir;
mod encoder;
mod fields;
mod layout;
mod leaf;
mod numbers;
mod putters;
mod read;
mod reader;
mod refused;
mod shared;
mod walk;

#[cfg(test)]
mod flipped;

pub(crate) use self::{
    archived::{ArchivedNode, ArchivedValue, decode},
    blob::ValueBlob,
    bounds::{capacity, Unread},
    depth::{Depth, DEFAULT_MAX_DEPTH},
    dir::{ArchivedDir, encode_dir},
    encoder::encode,
    layout::Layout,
    leaf::{put_leaf, ArchivedLeaf},
    putters::{put_bytes, put_u32},
    reader::Reader,
};

// The walk that Serde drives itself.
#[cfg(feature = "serde")]
pub(crate) use self::walk::{Elements, Fields};

// The code of the derive drives it from the crate of its user, and so does an `AData` written by hand, through `data`.
pub use self::encoder::NodeEncoder;

#[cfg(test)]
pub(crate) use self::flipped::flipped;
