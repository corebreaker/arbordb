//! `NonZero<T>`, for each type of integer `T`, as [`AValue`] and [`AData`]: the leaf of the integer that it holds.
//!
//! So a field may go from an integer to its `NonZero`, or back, and load the values stored before.
//! A 0 alone fails to load as a `NonZero`, as a scalar of another type does,
//! and an integer that the platform has no `usize` or `isize` for.

use std::num::NonZero;

use super::{
    definition::AData,
    leaf::{Leaf, LeafMut},
    value::{scalar_adata, AValue},
    NodeEncoder,
    Scalar,
};

use crate::{
    access::{Reader, Writer},
    error::{AdbError, AdbResult},
    path::VPath,
};

/// `refused`, the refusal to read an integer from a scalar, as that of its `NonZero`, which errors name `expected`.
/// Where the platform does not hold the integer, the refusal tells so for either.
#[cold]
fn of_nonzero(expected: &'static str, refused: AdbError) -> AdbError {
    match refused {
        AdbError::TypeMismatch {
            found,
            ..
        } => AdbError::TypeMismatch {
            expected,
            found,
        },
        other => other,
    }
}

/// Implements [`AValue`] and [`AData`] for the `NonZero` of each `$integer`.
macro_rules! nonzero_values {
    ($($integer:ident),+) => {$(
        impl AValue for NonZero<$integer> {
            fn to_scalar(&self) -> Scalar {
                self.get().to_scalar()
            }

            fn from_scalar(scalar: &Scalar) -> AdbResult<Self> {
                let expected = concat!("nonzero_", stringify!($integer));

                match $integer::from_scalar(scalar).map(Self::new) {
                    Ok(Some(value)) => Ok(value),
                    Ok(None) => Err(AdbError::TypeMismatch {
                        expected,
                        found: "zero",
                    }),
                    Err(refused) => Err(of_nonzero(expected, refused)),
                }
            }
        }

        scalar_adata!(NonZero<$integer>);
    )+};
}

nonzero_values!(i8, i16, i32, i64, i128, isize, u8, u16, u32, u64, u128, usize);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_nonzero_maps_to_the_scalar_of_its_integer_and_back() {
        macro_rules! assert_maps {
            ($($integer:ident => $variant:ident, $name:literal;)+) => {$({
                for integer in [1, $integer::MAX] {
                    let value = NonZero::new(integer).unwrap();

                    assert_eq!(value.to_scalar(), Scalar::$variant(integer as _));
                    assert_eq!(NonZero::<$integer>::from_scalar(&value.to_scalar()).unwrap(), value);
                }

                for (scalar, found) in [
                    (Scalar::$variant(0), "zero"),
                    (Scalar::Bool(true), "bool"),
                    (Scalar::Null, "null"),
                ] {
                    assert_eq!(
                        NonZero::<$integer>::from_scalar(&scalar).unwrap_err().to_string(),
                        format!("type mismatch: expected {}, found {found}", $name)
                    );
                }
            })+};
        }

        assert_maps! {
            i8 => I8, "nonzero_i8";
            i16 => I16, "nonzero_i16";
            i32 => I32, "nonzero_i32";
            i64 => I64, "nonzero_i64";
            i128 => I128, "nonzero_i128";
            isize => I64, "nonzero_isize";
            u8 => U8, "nonzero_u8";
            u16 => U16, "nonzero_u16";
            u32 => U32, "nonzero_u32";
            u64 => U64, "nonzero_u64";
            u128 => U128, "nonzero_u128";
            usize => U64, "nonzero_usize";
        }
    }

    #[test]
    fn a_nonzero_that_the_platform_does_not_hold_is_told_as_its_integer_is() {
        let refused = || AdbError::Conversion(String::from("this platform has no `usize` for 4294967296"));

        assert_eq!(
            of_nonzero("nonzero_usize", refused()).to_string(),
            refused().to_string()
        );
    }
}
