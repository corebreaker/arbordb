//! The unit type, `()`, as [`AValue`] and [`AData`]: a `Null` leaf, since its one value tells nothing.
//!
//! It stands for a part that holds nothing, as the argument of a generic type: the values of a map whose keys are all
//! that it has to tell, say.
//!
//! An option stores its `None` as a `Null` leaf too: a `Some(())` so loads as `None`, as a `Some(None)` does.

use super::{
    definition::AData,
    leaf::{Leaf, LeafMut},
    value::AValue,
    NodeEncoder,
    Scalar,
    Stored,
};

use crate::{
    access::{Reader, Writer},
    error::{AdbError, AdbResult},
    path::VPath,
};

impl AValue for () {
    fn to_scalar(&self) -> Scalar {
        Scalar::Null
    }

    fn from_scalar(scalar: &Scalar) -> AdbResult<Self> {
        match scalar {
            Scalar::Null => Ok(()),
            other => Err(AdbError::TypeMismatch {
                expected: "unit",
                found:    other.type_str(),
            }),
        }
    }
}

impl AData for () {
    type Mut<'t> = LeafMut<'t, ()>;
    type Ref<'t> = Leaf<'t, ()>;

    const COMES_BACK: bool = false;
    const MAY_BE_MISSING: bool = false;
    const MAY_NOT_END: bool = false;
    const STORED: Stored = Stored::Container;

    fn store<W: Writer>(&self, writer: &W, at: &VPath) -> AdbResult<()> {
        writer.put_scalar(at, Scalar::Null)
    }

    fn encode_node(&self, enc: &mut NodeEncoder) -> AdbResult<u32> {
        enc.leaf(&Scalar::Null)
    }

    fn load<R: Reader>(reader: &R, at: &VPath) -> AdbResult<Self> {
        Self::from_scalar(&reader.leaf_at(at)?)
    }
}
