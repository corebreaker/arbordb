//! The never type as [`AValue`] and [`AData`]: a type that has no value.
//!
//! It stands for what cannot be, as the argument of a generic type: the error of an outcome that never fails, say.
//! That type then stores its other values, loads them and opens them as with any argument,
//! as it does with an enum that has no variant, which the derive takes.
//! `Infallible` is another name of the never type.

use super::{
    definition::AData,
    leaf::{Leaf, LeafMut},
    value::AValue,
    Scalar,
};

use crate::{
    access::{Reader, Writer},
    error::{AdbError, AdbResult},
    path::VPath,
};

/// The never type has no value: none becomes a scalar, and no scalar is one.
impl AValue for ! {
    // no-coverage:start — there is no value to call it on
    fn to_scalar(&self) -> Scalar {
        *self
    }

    // no-coverage:stop

    fn from_scalar(scalar: &Scalar) -> AdbResult<Self> {
        Err(AdbError::TypeMismatch {
            expected: "never",
            found:    scalar.type_str(),
        })
    }
}

/// The never type, of which `Infallible` is another name, has no value: none is ever stored, and no vnode loads as one.
impl AData for ! {
    type Mut<'t> = LeafMut<'t, !>;
    type Ref<'t> = Leaf<'t, !>;

    const COMES_BACK: bool = false;
    const SCALAR: bool = false;

    // no-coverage:start — there is no value to call it on
    fn store<W: Writer>(&self, _writer: &W, _at: &VPath) -> AdbResult<()> {
        *self
    }

    // no-coverage:stop

    fn load<R: Reader>(reader: &R, at: &VPath) -> AdbResult<Self> {
        match reader.kind_at(at)? {
            Some(kind) => Err(AdbError::UnexpectedNode {
                path:     at.clone(),
                expected: "none, as `!` has no value",
                found:    kind.as_str(),
            }),
            None => Err(AdbError::PathNotFound(at.clone())),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::access::MemWriter;
    use std::{assert_matches, convert::Infallible};

    #[test]
    fn no_scalar_is_a_value_of_the_never_type() {
        let error = <!>::from_scalar(&Scalar::I64(1)).unwrap_err();
        assert_eq!(error.to_string(), "type mismatch: expected never, found i64");

        // An option of it is `None` alone, which `Null` stands for.
        assert_eq!(Option::<!>::from_scalar(&Scalar::Null).unwrap(), None);
        assert_eq!(None::<!>.to_scalar(), Scalar::Null);
        assert!(Option::<!>::from_scalar_owned(Scalar::Bool(true)).is_err());
    }

    #[test]
    fn no_vnode_loads_as_a_value_of_the_never_type() {
        let value = MemWriter::new();
        let name = VPath::root().child_name("name");
        value.put_scalar(&name, Scalar::Bool(true)).unwrap();

        let error = <! as AData>::load(&value, &name).unwrap_err();
        assert_eq!(
            error.to_string(),
            "unexpected vnode at 'name': expected none, as `!` has no value, found leaf"
        );

        // `Infallible` is the same type, whatever the vnode.
        let whole = Infallible::load(&value, &VPath::root());
        assert_matches!(
            whole,
            Err(AdbError::UnexpectedNode {
                found: "object",
                ..
            })
        );

        let missing = <! as AData>::load(&value, &VPath::root().child_name("missing"));
        assert_matches!(missing, Err(AdbError::PathNotFound(_)));
    }
}
