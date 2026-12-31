//! The [`AValue`] trait, mapping Rust types to and from a [`Scalar`].

use std::fmt::Display;

use jiff::{
    civil::{Date, Time},
    SignedDuration,
    Timestamp,
};

use uuid::Uuid;

use super::{
    definition::AData,
    leaf::{Leaf, LeafMut},
    NodeEncoder,
    Scalar,
};

use crate::{
    access::{Reader, Writer},
    error::{AdbError, AdbResult},
    path::VPath,
    AKey,
    FKey,
};

/// A Rust type that maps to and from a single persisted [`Scalar`] (leaf) value.
pub trait AValue: Sized {
    /// Converts this value into its scalar representation.
    fn to_scalar(&self) -> Scalar;

    /// Reconstructs this value from a stored scalar.
    fn from_scalar(scalar: &Scalar) -> AdbResult<Self>;

    /// Reconstructs this value from an **owned** scalar, consuming it. The read path
    /// always owns the [`Scalar`] it just decoded, so a heap-backed type (a string,
    /// a byte string, a big number) can move its payload out instead of cloning it —
    /// no second allocation. The default forwards to [`from_scalar`](Self::from_scalar).
    fn from_scalar_owned(scalar: Scalar) -> AdbResult<Self> {
        Self::from_scalar(&scalar)
    }
}

impl AValue for Scalar {
    fn to_scalar(&self) -> Scalar {
        self.clone()
    }

    fn from_scalar(scalar: &Scalar) -> AdbResult<Self> {
        Ok(scalar.clone())
    }

    fn from_scalar_owned(scalar: Scalar) -> AdbResult<Self> {
        Ok(scalar)
    }
}

/// The refusal to read the type that `expected` names from `found`, a scalar of another one.
pub(super) fn mismatch(expected: &'static str, found: &Scalar) -> AdbError {
    AdbError::TypeMismatch {
        expected,
        found: found.type_str(),
    }
}

/// [`mismatch`], which drops the scalar itself, out of the way of a read that finds the type that it expects.
#[cold]
pub(super) fn mismatch_owned(expected: &'static str, found: Scalar) -> AdbError {
    mismatch(expected, &found)
}

/// Implements [`AValue`] for a type that one variant of [`Scalar`] holds, and that errors name `$name`.
///
/// A `Copy` type goes with `forget`: once its value is read out of the scalar, nothing is left there to drop.
/// The compiler does not see it by itself wherever it inlines a load, and has the variant looked at again for it.
macro_rules! scalar_value {
    ($t:ty, $variant:ident, $name:literal $(, $forget:ident)?) => {
        impl AValue for $t {
            fn to_scalar(&self) -> Scalar {
                Scalar::$variant(self.clone())
            }

            fn from_scalar(scalar: &Scalar) -> AdbResult<Self> {
                match scalar {
                    Scalar::$variant(v) => Ok(v.clone()),
                    other => Err(mismatch($name, other)),
                }
            }

            // Move the payload out of the owned scalar — a real win for the
            // heap-backed variants (`Str`, `Bytes`, the big numbers), and no worse
            // than the clone for the `Copy` ones.
            fn from_scalar_owned(scalar: Scalar) -> AdbResult<Self> {
                match scalar {
                    Scalar::$variant(v) => {
                        $(std::mem::$forget(scalar);)?

                        Ok(v)
                    }
                    other => Err(mismatch_owned($name, other)),
                }
            }
        }
    };
}

pub(super) use scalar_value;

scalar_value!(bool, Bool, "bool", forget);
scalar_value!(i8, I8, "i8", forget);
scalar_value!(i16, I16, "i16", forget);
scalar_value!(i32, I32, "i32", forget);
scalar_value!(i64, I64, "i64", forget);
scalar_value!(i128, I128, "i128", forget);
scalar_value!(u8, U8, "u8", forget);
scalar_value!(u16, U16, "u16", forget);
scalar_value!(u32, U32, "u32", forget);
scalar_value!(u64, U64, "u64", forget);
scalar_value!(u128, U128, "u128", forget);
scalar_value!(f32, F32, "f32", forget);
scalar_value!(f64, F64, "f64", forget);
scalar_value!(String, Str, "str");
scalar_value!(Vec<u8>, Bytes, "bytes");
scalar_value!(Uuid, Uuid, "uuid", forget);
scalar_value!(Date, Date, "date", forget);
scalar_value!(Time, Time, "time", forget);
scalar_value!(Timestamp, DateTime, "datetime", forget);
scalar_value!(SignedDuration, Duration, "duration", forget);

#[cfg(feature = "bigint-as-scalar")]
scalar_value!(num_bigint::BigInt, BigInt, "bigint");

#[cfg(feature = "bigfloat-as-scalar")]
scalar_value!(num_bigfloat::BigFloat, BigFloat, "bigfloat");

#[cfg(feature = "rational-as-scalar")]
scalar_value!(super::rational::BigRational, Rational, "rational");

/// The integer `stored`, as a `usize` or an `isize`, the type `T` that errors name `expected`.
///
/// It fails where the platform is too narrow for that integer, as one of 32 bits may be for one stored on 64:
/// an `as` would drop the upper half of the integer there, and so give another one.
fn of_platform<S, T>(stored: S, expected: &'static str) -> AdbResult<T>
where
    S: Copy + Display,
    T: TryFrom<S>, {
    T::try_from(stored).map_err(|_| AdbError::Conversion(format!("this platform has no `{expected}` for {stored}")))
}

// Platform-dependent integer widths are normalised to a fixed width so the
// on-disk format is portable.
impl AValue for usize {
    fn to_scalar(&self) -> Scalar {
        Scalar::U64(*self as u64)
    }

    fn from_scalar(scalar: &Scalar) -> AdbResult<Self> {
        match scalar {
            Scalar::U64(v) => of_platform(*v, "usize"),
            other => Err(AdbError::TypeMismatch {
                expected: "usize",
                found:    other.type_str(),
            }),
        }
    }
}

impl AValue for isize {
    fn to_scalar(&self) -> Scalar {
        Scalar::I64(*self as i64)
    }

    fn from_scalar(scalar: &Scalar) -> AdbResult<Self> {
        match scalar {
            Scalar::I64(v) => of_platform(*v, "isize"),
            other => Err(AdbError::TypeMismatch {
                expected: "isize",
                found:    other.type_str(),
            }),
        }
    }
}

// A `char` is a text of one character, as it is for Serde and in an export.
impl AValue for char {
    fn to_scalar(&self) -> Scalar {
        Scalar::Str(self.to_string())
    }

    fn from_scalar(scalar: &Scalar) -> AdbResult<Self> {
        let read = match scalar {
            Scalar::Str(text) => text.parse().ok(),
            _ => None,
        };

        read.ok_or_else(|| AdbError::TypeMismatch {
            expected: "char",
            found:    scalar.type_str(),
        })
    }
}

impl AValue for AKey {
    fn to_scalar(&self) -> Scalar {
        Scalar::Uuid((*self).into())
    }

    fn from_scalar(scalar: &Scalar) -> AdbResult<Self> {
        match scalar {
            Scalar::Uuid(uuid) => Ok(AKey::from_bytes(*uuid.as_bytes())),
            Scalar::Null => Ok(AKey::ROOT),
            Scalar::Bytes(v) => AKey::try_from_bytes(v),
            Scalar::U128(v) => Ok(AKey::from(*v)),
            other => Err(AdbError::TypeMismatch {
                expected: "akey",
                found:    other.type_str(),
            }),
        }
    }
}

// Its scalar is one link, whatever the type that the value it leads to loads as: that type is told nowhere in storage.
impl<T> AValue for FKey<T> {
    fn to_scalar(&self) -> Scalar {
        Scalar::FKey(self.cast())
    }

    fn from_scalar(scalar: &Scalar) -> AdbResult<Self> {
        Self::from_scalar_owned(scalar.clone())
    }

    fn from_scalar_owned(scalar: Scalar) -> AdbResult<Self> {
        match scalar {
            Scalar::FKey(link) => Ok(link.into_cast()),
            other => Err(AdbError::TypeMismatch {
                expected: "fkey",
                found:    other.type_str(),
            }),
        }
    }
}

impl<T: AValue> AValue for Option<T> {
    fn to_scalar(&self) -> Scalar {
        match self {
            Some(v) => v.to_scalar(),
            None => Scalar::Null,
        }
    }

    fn from_scalar(scalar: &Scalar) -> AdbResult<Self> {
        match scalar {
            Scalar::Null => Ok(None),
            other => Ok(Some(T::from_scalar(other)?)),
        }
    }

    fn from_scalar_owned(scalar: Scalar) -> AdbResult<Self> {
        match scalar {
            Scalar::Null => Ok(None),
            other => Ok(Some(T::from_scalar_owned(other)?)),
        }
    }
}

// Every scalar type is also `AData`: it stores as a single leaf, so a scalar field
// and a composite field decompose through the same trait. The impls are concrete
// (not a blanket over `AValue`) to stay coherent with the container and derived impls.
// That of `String` stands beside those of the other texts (`text`).
//
// An `AKey` is the exception, on purpose. It reads a `Null` leaf as `AKey::ROOT`:
// a field of that type would load a `None` stored before as the key of the root, with no error.
// Nor does it tell which table holds what has it: an `FKey` does.
//
// `$param` is the parameter of a type that takes one, whatever it is.
macro_rules! scalar_adata {
    ($t:ty $(, $param:ident)?) => {
        impl$(<$param>)? AData for $t {
            type Mut<'t> = LeafMut<'t, $t>;
            type Ref<'t> = Leaf<'t, $t>;

            const COMES_BACK: bool = false;
            const MAY_BE_MISSING: bool = false;
            const MAY_NOT_END: bool = false;

            fn store<W: Writer>(&self, writer: &W, at: &VPath) -> AdbResult<()> {
                writer.put_scalar(at, self.to_scalar())
            }

            fn load<R: Reader>(reader: &R, at: &VPath) -> AdbResult<Self> {
                <$t>::from_scalar_owned(reader.leaf_at(at)?)
            }

            fn encode_node(&self, enc: &mut NodeEncoder) -> AdbResult<u32> {
                enc.leaf(&self.to_scalar())
            }
        }
    };
}

pub(super) use scalar_adata;

scalar_adata!(bool);
scalar_adata!(char);
scalar_adata!(i8);
scalar_adata!(i16);
scalar_adata!(i32);
scalar_adata!(i64);
scalar_adata!(i128);
scalar_adata!(u8);
scalar_adata!(u16);
scalar_adata!(u32);
scalar_adata!(u64);
scalar_adata!(u128);
scalar_adata!(f32);
scalar_adata!(f64);
scalar_adata!(usize);
scalar_adata!(isize);
scalar_adata!(Uuid);
scalar_adata!(Date);
scalar_adata!(Time);
scalar_adata!(Timestamp);
scalar_adata!(SignedDuration);
scalar_adata!(FKey<T>, T);

// One whose type is known only once the program runs: it loads from a leaf of any type.
scalar_adata!(Scalar);

// When a big-number type is BOTH a native `Scalar` and an as-data type, it stores
// as its native leaf. The as-data-only path (`Bytes` leaf) lives in `bignum`.
#[cfg(all(feature = "bigint-as-scalar", feature = "bigint-as-data"))]
scalar_adata!(num_bigint::BigInt);

#[cfg(all(feature = "bigfloat-as-scalar", feature = "bigfloat-as-data"))]
scalar_adata!(num_bigfloat::BigFloat);

#[cfg(all(feature = "rational-as-scalar", feature = "rational-as-data"))]
scalar_adata!(super::rational::BigRational);

#[cfg(test)]
mod tests {
    use std::assert_matches;

    use super::*;

    #[test]
    fn scalar_is_its_own_avalue() {
        let scalar = Scalar::I32(5);

        assert_eq!(scalar.to_scalar(), scalar);
        assert_eq!(Scalar::from_scalar(&scalar).unwrap(), scalar);
    }

    #[test]
    fn platform_widths_normalise_to_fixed_widths() {
        assert_eq!(7usize.to_scalar(), Scalar::U64(7));
        assert_eq!(usize::from_scalar(&Scalar::U64(7)).unwrap(), 7);
        assert_matches!(usize::from_scalar(&Scalar::I32(1)), Err(AdbError::TypeMismatch { .. }));

        assert_eq!((-7isize).to_scalar(), Scalar::I64(-7));
        assert_eq!(isize::from_scalar(&Scalar::I64(-7)).unwrap(), -7);
        assert_matches!(isize::from_scalar(&Scalar::U8(1)), Err(AdbError::TypeMismatch { .. }));
    }

    #[test]
    fn an_integer_that_the_platform_does_not_hold_is_refused() {
        // What a `usize` and an `isize` are on a platform of 32 bits, whatever that of the test.
        let size = |stored| of_platform::<u64, u32>(stored, "usize");
        let offset = |stored| of_platform::<i64, i32>(stored, "isize");

        assert_eq!(size(4_294_967_295).unwrap(), u32::MAX);
        assert_eq!(offset(2_147_483_647).unwrap(), i32::MAX);
        assert_eq!(offset(-2_147_483_648).unwrap(), i32::MIN);

        for (refused, integer) in [
            (size(4_294_967_296).unwrap_err(), "`usize` for 4294967296"),
            (offset(2_147_483_648).unwrap_err(), "`isize` for 2147483648"),
            (offset(-2_147_483_649).unwrap_err(), "`isize` for -2147483649"),
        ] {
            assert_eq!(
                refused.to_string(),
                format!("conversion failed: this platform has no {integer}")
            );
        }
    }

    #[test]
    fn akey_reads_from_several_scalar_flavours() {
        let key = AKey::from(0x1234u128);

        assert_eq!(key.to_scalar(), Scalar::Uuid(key.into()));
        assert_eq!(AKey::from_scalar(&Scalar::Uuid(key.into())).unwrap(), key);
        assert_eq!(AKey::from_scalar(&Scalar::Null).unwrap(), AKey::ROOT);
        assert_eq!(
            AKey::from_scalar(&Scalar::Bytes(key.into_bytes().to_vec())).unwrap(),
            key
        );
        assert_eq!(AKey::from_scalar(&Scalar::U128(0x1234)).unwrap(), key);
        assert_matches!(
            AKey::from_scalar(&Scalar::Bool(true)),
            Err(AdbError::TypeMismatch { .. })
        );
    }

    #[test]
    fn a_link_reads_from_a_link_alone_whatever_the_type_that_it_leads_to() {
        /// A type that is no `AData`, nor anything else.
        struct Nothing;

        let link = FKey::<Nothing>::recorded("users", AKey::from(7_u128)).unwrap();
        let scalar = link.to_scalar();

        assert_eq!(scalar, Scalar::FKey(link.cast()));
        assert!(FKey::from_scalar(&scalar).unwrap() == link);
        assert!(FKey::<u8>::from_scalar_owned(scalar).unwrap() == link.cast());

        // A `None` stored before is no link, nor is the key of what it leads to.
        for other in [Scalar::Null, link.key().to_scalar(), Scalar::Str(link.to_string())] {
            let refused = FKey::<Nothing>::from_scalar(&other);

            assert_matches!(
                refused,
                Err(AdbError::TypeMismatch {
                    expected: "fkey",
                    ..
                })
            );
        }
    }

    #[test]
    fn option_maps_none_to_null_and_back() {
        assert_eq!(Some(3i32).to_scalar(), Scalar::I32(3));
        assert_eq!(Option::<i32>::None.to_scalar(), Scalar::Null);

        assert_eq!(Option::<i32>::from_scalar(&Scalar::Null).unwrap(), None);
        assert_eq!(Option::<i32>::from_scalar(&Scalar::I32(3)).unwrap(), Some(3));
    }

    // When both features are on (e.g. `--all-features`), a big number stores as its
    // native `Scalar` leaf through `AData` — the as-data `Bytes` path is compiled out.
    #[cfg(all(feature = "bigint-as-scalar", feature = "bigint-as-data"))]
    #[test]
    fn bigint_is_adata_via_a_native_scalar_leaf() {
        use num_bigint::BigInt;

        use crate::ArborDb;

        let big = BigInt::parse_bytes(b"123456789012345678901234567890", 10).unwrap();

        let db = ArborDb::create_in_memory().unwrap();
        let table = db.open_table("t").unwrap();

        {
            let w = table.write().unwrap();
            w.store::<BigInt>("x", &big).unwrap();
            w.commit().unwrap();
        }

        // Round-trips through `from_scalar(Scalar::BigInt)`, so it was stored as the
        // native scalar, not as a `Bytes` leaf.
        let r = table.read().unwrap();
        assert_eq!(r.load::<BigInt>("x").unwrap(), Some(big));
    }

    #[test]
    fn from_scalar_owned_default_forwards_to_from_scalar() {
        // `usize` does not override `from_scalar_owned`, so it exercises the default.
        assert_eq!(<usize as AValue>::from_scalar_owned(Scalar::U64(9)).unwrap(), 9);
    }

    #[test]
    fn a_scalar_owns_itself_from_an_owned_scalar() {
        assert_eq!(Scalar::from_scalar_owned(Scalar::I32(5)).unwrap(), Scalar::I32(5));
    }

    #[test]
    fn a_scalar_value_rejects_a_mismatched_scalar() {
        assert_matches!(
            i64::from_scalar(&Scalar::Bool(true)),
            Err(AdbError::TypeMismatch {
                expected: "i64",
                ..
            })
        );
    }

    #[test]
    fn an_option_reads_from_an_owned_scalar() {
        assert_eq!(Option::<i32>::from_scalar_owned(Scalar::Null).unwrap(), None);
        assert_eq!(Option::<i32>::from_scalar_owned(Scalar::I32(3)).unwrap(), Some(3));
    }
}
