//! [`ValueBlob`] — the bytes that store a value, with what the transaction that writes them records of it.

use std::ops::Deref;

use crate::data::Needs;

/// The bytes that store a value, as [`NodeEncoder::blob`](super::NodeEncoder::blob) writes them.
///
/// It tells what the scalars of the value [need](Needs), which the database that stores it must record:
/// the encoder goes through each of them anyway, where the bytes would tell it only once walked whole.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct ValueBlob {
    /// The bytes, header included.
    bytes: Vec<u8>,
    /// What the scalars of the value need.
    needs: Needs,
}

impl ValueBlob {
    /// The blob that `bytes` make, of a value whose scalars need `needs`.
    pub(super) fn new(bytes: Vec<u8>, needs: Needs) -> Self {
        Self {
            bytes,
            needs,
        }
    }

    /// What the scalars of the value need.
    pub(crate) fn needs(&self) -> Needs {
        self.needs
    }
}

impl Deref for ValueBlob {
    type Target = [u8];

    fn deref(&self) -> &[u8] {
        &self.bytes
    }
}
