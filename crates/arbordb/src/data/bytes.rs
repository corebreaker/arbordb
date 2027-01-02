//! The [`Bytes`] newtype: an opaque byte string stored as a single leaf.
//!
//! Unlike `Vec<u8>` and `[u8; N]` (which are `AData` as a list of `u8` leaves), `Bytes` maps to
//! one [`Scalar::Bytes`] leaf, so it is both cheaper and read back as a whole.

use super::{
    leaf::{Leaf, LeafMut},
    AData,
    AValue,
    NodeEncoder,
    Scalar,
};

use crate::{
    access::{Reader, Writer},
    error::{AdbError, AdbResult},
    path::VPath,
};

/// An opaque byte string, stored as a single leaf.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Bytes(pub Vec<u8>);

impl AValue for Bytes {
    fn to_scalar(&self) -> Scalar {
        Scalar::Bytes(self.0.clone())
    }

    fn from_scalar(scalar: &Scalar) -> AdbResult<Self> {
        match scalar {
            Scalar::Bytes(bytes) => Ok(Bytes(bytes.clone())),
            other => Err(AdbError::TypeMismatch {
                expected: "bytes",
                found:    other.type_str(),
            }),
        }
    }

    fn from_scalar_owned(scalar: Scalar) -> AdbResult<Self> {
        Vec::from_scalar_owned(scalar).map(Bytes)
    }
}

impl AData for Bytes {
    type Mut<'t> = LeafMut<'t, Bytes>;
    type Ref<'t> = Leaf<'t, Bytes>;

    const COMES_BACK: bool = false;
    const MAY_BE_MISSING: bool = false;
    const MAY_NOT_END: bool = false;

    fn store<W: Writer>(&self, writer: &W, at: &VPath) -> AdbResult<()> {
        writer.put_scalar(at, self.to_scalar())
    }

    fn load<R: Reader>(reader: &R, at: &VPath) -> AdbResult<Self> {
        Self::from_scalar_owned(reader.leaf_at(at)?)
    }

    fn encode_node(&self, enc: &mut NodeEncoder) -> AdbResult<u32> {
        enc.bytes(&self.0)
    }
}

impl From<Vec<u8>> for Bytes {
    fn from(bytes: Vec<u8>) -> Self {
        Bytes(bytes)
    }
}

impl From<Bytes> for Vec<u8> {
    fn from(bytes: Bytes) -> Self {
        bytes.0
    }
}

#[cfg(test)]
mod tests {
    use std::{assert_matches, collections::BTreeMap};

    use super::*;
    use crate::{
        access::ArchivedReader,
        codec::{self, Depth, Layout},
        value::Value,
    };

    #[test]
    fn a_scalar_that_holds_bytes_gives_them_back() {
        let bytes = Bytes(vec![1, 2, 3]);

        assert_eq!(Bytes::from_scalar(&bytes.to_scalar()).unwrap(), bytes);
        assert_eq!(Bytes::from_scalar_owned(bytes.to_scalar()).unwrap(), bytes);
    }

    #[test]
    fn from_scalar_rejects_a_non_bytes_scalar() {
        assert_matches!(
            Bytes::from_scalar(&Scalar::I64(1)),
            Err(AdbError::TypeMismatch {
                expected: "bytes",
                ..
            })
        );
    }

    #[test]
    fn converts_to_and_from_a_vec() {
        let bytes: Bytes = vec![1u8, 2, 3].into();
        assert_eq!(bytes, Bytes(vec![1, 2, 3]));

        let raw: Vec<u8> = bytes.into();
        assert_eq!(raw, vec![1, 2, 3]);
    }

    #[test]
    fn load_reports_an_absent_path() {
        let entry = codec::encode(&Value::Node(BTreeMap::new()), Layout::NEWEST, Depth::default()).unwrap();
        let reader = ArchivedReader::new(entry, 0, Depth::default()).unwrap();
        let missing = VPath::root().child_name("b");

        assert_matches!(Bytes::load(&reader, &missing), Err(AdbError::PathNotFound(path)) if path == missing);
    }
}
