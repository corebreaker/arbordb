//! The type tags that begin the encoding of each scalar in an index key.
//!
//! Their relative order fixes the (arbitrary but deterministic) ordering between distinct scalar types;
//! within a type the body decides.
//! `Null` is the smallest so a missing/`Null` column sorts first (ascending).

pub(super) const NULL: u8 = 0;
pub(super) const BOOL: u8 = 1;
pub(super) const I8: u8 = 2;
pub(super) const I16: u8 = 3;
pub(super) const I32: u8 = 4;
pub(super) const I64: u8 = 5;
pub(super) const I128: u8 = 6;
pub(super) const U8: u8 = 7;
pub(super) const U16: u8 = 8;
pub(super) const U32: u8 = 9;
pub(super) const U64: u8 = 10;
pub(super) const U128: u8 = 11;
pub(super) const F32: u8 = 12;
pub(super) const F64: u8 = 13;
pub(super) const STR: u8 = 14;
pub(super) const BYTES: u8 = 15;
pub(super) const UUID: u8 = 16;
pub(super) const DATE: u8 = 17;
pub(super) const TIME: u8 = 18;
pub(super) const DATETIME: u8 = 19;
pub(super) const DURATION: u8 = 20;
#[cfg(feature = "bigint-as-scalar")]
pub(super) const BIG_INT: u8 = 21;
// The `BigFloat` classes each get their own tag, and unlike the exact storage tags these are laid out
// in ascending value order so the leading byte alone sorts the classes:
// −∞ < negatives < 0 < positives < +∞. NaN is unordered, so it is parked at the top of the block.
#[cfg(feature = "bigfloat-as-scalar")]
pub(super) const BIG_FLOAT_NEG_INF: u8 = 22;
#[cfg(feature = "bigfloat-as-scalar")]
pub(super) const BIG_FLOAT_NEG: u8 = 23;
#[cfg(feature = "bigfloat-as-scalar")]
pub(super) const BIG_FLOAT_ZERO: u8 = 24;
#[cfg(feature = "bigfloat-as-scalar")]
pub(super) const BIG_FLOAT_POS: u8 = 25;
#[cfg(feature = "bigfloat-as-scalar")]
pub(super) const BIG_FLOAT_POS_INF: u8 = 26;
#[cfg(feature = "bigfloat-as-scalar")]
pub(super) const BIG_FLOAT_NAN: u8 = 27;
#[cfg(feature = "rational-as-scalar")]
pub(super) const BIG_RATIONAL: u8 = 28;
pub(super) const FKEY: u8 = 29;
pub(super) const STD_DURATION: u8 = 30;
pub(super) const SYSTEM_TIME: u8 = 31;
// An `IpAddr` is an address of either version, and so is a `SocketAddr`, which orders those of IPv4 first:
// the two tags of each follow one another, in that order.
pub(super) const IPV4_ADDR: u8 = 32;
pub(super) const IPV6_ADDR: u8 = 33;
pub(super) const SOCKET_ADDR_V4: u8 = 34;
pub(super) const SOCKET_ADDR_V6: u8 = 35;

/// The byte that begins a signed big integer: the class of its sign, in ascending value order.
#[cfg(any(feature = "bigint-as-scalar", feature = "rational-as-scalar"))]
pub(super) mod sign {
    pub(in super::super) const NEG: u8 = 0;
    pub(in super::super) const ZERO: u8 = 1;
    pub(in super::super) const POS: u8 = 2;
}

/// The byte that follows each term of the continued fraction of a rational: another term comes, or none does.
/// The stop at an odd position sorts below a continuation there, and the one at an even position above it.
#[cfg(feature = "rational-as-scalar")]
pub(super) mod term {
    pub(in super::super) const STOP_ODD: u8 = 0;
    pub(in super::super) const CONTINUE: u8 = 1;
    pub(in super::super) const STOP_EVEN: u8 = 2;
}
