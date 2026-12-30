//! [`ValueBlob`] — the bytes that store a value, with what the transaction that writes them records of it.

use std::ops::Deref;

/// The bytes that store a value, as [`NodeEncoder::blob`](super::NodeEncoder::blob) writes them.
///
/// It tells whether the value holds a link ([`FKey`](crate::FKey)), since the database that stores one must record so
/// ([`DbInner::foreign_keys`](crate::db::DbInner::foreign_keys)):
/// the encoder goes through each scalar anyway, where the bytes would tell it only once walked whole.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct ValueBlob {
    /// The bytes, header included.
    bytes:      Vec<u8>,
    /// Whether a leaf of the value is a link.
    holds_link: bool,
}

impl ValueBlob {
    /// The blob that `bytes` make, of a value that holds a link when `holds_link`.
    pub(super) fn new(bytes: Vec<u8>, holds_link: bool) -> Self {
        Self {
            bytes,
            holds_link,
        }
    }

    /// Whether the value holds a link to another one.
    pub(crate) fn holds_link(&self) -> bool {
        self.holds_link
    }
}

impl Deref for ValueBlob {
    type Target = [u8];

    fn deref(&self) -> &[u8] {
        &self.bytes
    }
}
