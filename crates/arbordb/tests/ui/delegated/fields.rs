//! `#[arbor(...)]` on a field of a type stored as another one, which the other type, stored and loaded in its place,
//! leaves without effect: each is refused where it is written, on a field of a struct of any kind or of a union,
//! a known attribute, an unknown one and one that names no function alike.
//! Each type has the conversions that its `from` and `into` name: only its attributes fail to compile.

use arbordb::AData;

/// A struct with named fields.
#[derive(AData, Clone)]
#[arbor(from = "i64", into = "i64")]
struct Wrapped {
    // `bogus` is no attribute, and `no_such_fn` no function.
    #[arbor(rename = "x", bogus, skip_store_if = "no_such_fn")]
    value: i64,
    /// A field with two attributes, each refused.
    #[arbor(skip)]
    #[arbor(default)]
    cache: i64,
}

impl From<i64> for Wrapped {
    fn from(value: i64) -> Self {
        Self {
            value,
            cache: 0,
        }
    }
}

impl From<Wrapped> for i64 {
    fn from(wrapped: Wrapped) -> Self {
        wrapped.value
    }
}

/// A newtype struct, whose field names a module that does not exist.
#[derive(AData, Clone)]
#[arbor(from = "i64", into = "i64")]
struct Meters(#[arbor(with = "no_such_module")] i64);

impl From<i64> for Meters {
    fn from(meters: i64) -> Self {
        Self(meters)
    }
}

impl From<Meters> for i64 {
    fn from(meters: Meters) -> Self {
        meters.0
    }
}

/// A union.
#[derive(AData, Clone, Copy)]
#[arbor(from = "u32", into = "u32")]
union Bits {
    #[arbor(flatten)]
    int:   u32,
    float: f32,
}

impl From<u32> for Bits {
    fn from(int: u32) -> Self {
        Self {
            int,
        }
    }
}

impl From<Bits> for u32 {
    fn from(bits: Bits) -> Self {
        // SAFETY: both fields are four bytes wide, and any four bytes form a `u32`.
        unsafe { bits.int }
    }
}

fn main() {}
