//! Scalar leaf values: the [`Scalar`] enum and its storage encoding.

use std::{
    net::{Ipv4Addr, Ipv6Addr, SocketAddrV4, SocketAddrV6},
    time::Duration,
};

use uuid::Uuid;
use jiff::{
    civil::{Date, Time},
    SignedDuration,
    Timestamp,
};

#[cfg(feature = "bigint-as-scalar")]
use num_bigint::BigInt;

#[cfg(feature = "bigfloat-as-scalar")]
use num_bigfloat::{BigFloat, INF_NEG, INF_POS, NAN as FLOAT_NAN, ZERO as FLOAT_ZERO};

use super::needs::Needs;
use crate::{
    codec::{self, Reader},
    net::{decode_socket_addr_v4, decode_socket_addr_v6, put_socket_addr_v4, put_socket_addr_v6},
    time::{
        day_number,
        decode_date,
        decode_duration,
        decode_instant,
        decode_std_duration,
        decode_time,
        instant_parts,
        time_parts,
    },
    error::{AdbError, AdbResult},
    FKey,
};

#[cfg(feature = "rational-as-scalar")]
use super::rational::{decode_rational, BigRational};

mod tag {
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
    #[cfg(feature = "bigfloat-as-scalar")]
    pub(super) const BIG_FLOAT_ZERO: u8 = 22;
    #[cfg(feature = "bigfloat-as-scalar")]
    pub(super) const BIG_FLOAT_POS: u8 = 23;
    #[cfg(feature = "bigfloat-as-scalar")]
    pub(super) const BIG_FLOAT_NEG: u8 = 24;
    #[cfg(feature = "bigfloat-as-scalar")]
    pub(super) const BIG_FLOAT_NAN: u8 = 25;
    #[cfg(feature = "bigfloat-as-scalar")]
    pub(super) const BIG_FLOAT_INF_POS: u8 = 26;
    #[cfg(feature = "bigfloat-as-scalar")]
    pub(super) const BIG_FLOAT_INF_NEG: u8 = 27;
    #[cfg(feature = "rational-as-scalar")]
    pub(super) const BIG_RATIONAL: u8 = 28;
    pub(super) const FKEY: u8 = 29;
    pub(super) const STD_DURATION: u8 = 30;
    pub(super) const SYSTEM_TIME: u8 = 31;
    pub(super) const IPV4_ADDR: u8 = 32;
    pub(super) const IPV6_ADDR: u8 = 33;
    pub(super) const SOCKET_ADDR_V4: u8 = 34;
    pub(super) const SOCKET_ADDR_V6: u8 = 35;

    // A text, then bytes, whose length takes 1 byte, or 2, 3 or 4, each of which has a tag of its own, in that order.
    // Only a leaf of the second version of the layout of a value holds them.
    pub(super) const SHORT_STR: u8 = 36;
    pub(super) const SHORT_STR_LAST: u8 = 39;
    pub(super) const SHORT_BYTES: u8 = 40;
    pub(super) const SHORT_BYTES_LAST: u8 = 43;
}

/// A persisted scalar value: the content of a leaf vnode.
///
/// This is the dynamic, runtime representation of any value ArborDb can store in
/// a leaf. Rust types map to and from it through the [`AValue`](super::AValue) trait.
#[derive(Default, Clone, Debug, PartialEq)]
#[non_exhaustive]
pub enum Scalar {
    /// The absence of a value.
    #[default]
    Null,

    /// A boolean.
    Bool(bool),

    /// A signed 8-bit integer.
    I8(i8),

    /// A signed 16-bit integer.
    I16(i16),

    /// A signed 32-bit integer.
    I32(i32),

    /// A signed 64-bit integer.
    I64(i64),

    /// A signed 128-bit integer.
    I128(i128),

    /// An unsigned 8-bit integer.
    U8(u8),

    /// An unsigned 16-bit integer.
    U16(u16),

    /// An unsigned 32-bit integer.
    U32(u32),

    /// An unsigned 64-bit integer.
    U64(u64),

    /// An unsigned 128-bit integer.
    U128(u128),

    /// A 32-bit floating point number.
    F32(f32),

    /// A 64-bit floating point number.
    F64(f64),

    /// A duration of the standard library, which is never negative.
    /// One of `jiff` is a [`Duration`](Self::Duration), and neither loads as the other.
    StdDuration(Duration),

    /// A [`SystemTime`](std::time::SystemTime) of the standard library: its nanoseconds since the Unix epoch,
    /// negative before it. An instant of `jiff` is a [`DateTime`](Self::DateTime), and neither loads as the other.
    ///
    /// It keeps the time that was stored, whatever its year is, and whichever platform reads it:
    /// one that does not hold that time refuses to load it.
    SystemTime(i128),

    /// An IPv4 address.
    Ipv4Addr(Ipv4Addr),

    /// An IPv6 address.
    Ipv6Addr(Ipv6Addr),

    /// The IPv4 address of a socket, with its port.
    SocketAddrV4(SocketAddrV4),

    /// The IPv6 address of a socket, with its port, its flow information and its scope.
    //
    // Behind a pointer: were its 28 bytes held in place, a list of integers, or of UUIDs,
    // would take 13 to 16 % longer to load.
    SocketAddrV6(Box<SocketAddrV6>),

    /// A link to another value of the database.
    //
    // It is declared before the texts and the bytes, which take as much room as it does:
    // the compiler keeps the tag in what the last of the largest variants leaves free, and a link leaves too little.
    // A tag that stands apart has each read through an accessor take 2 ns more.
    FKey(FKey),

    /// A UTF-8 string.
    Str(String),

    /// An opaque byte string.
    Bytes(Vec<u8>),

    /// A free-standing UUID value (not a vnode key).
    Uuid(Uuid),

    /// A calendar date with no time zone, from the year -9999 to the year 9999.
    Date(Date),

    /// A wall-clock time with no time zone, which is never a leap second.
    Time(Time),

    /// A date and time in UTC, that is an instant, up to [`Timestamp::MAX`], in the evening of 30 December 9999.
    DateTime(Timestamp),

    /// A signed duration.
    Duration(SignedDuration),

    /// An arbitrary-precision signed integer.
    #[cfg(feature = "bigint-as-scalar")]
    BigInt(BigInt),

    /// A fixed-precision decimal float.
    #[cfg(feature = "bigfloat-as-scalar")]
    BigFloat(BigFloat),

    /// An arbitrary-precision rational.
    #[cfg(feature = "rational-as-scalar")]
    Rational(BigRational),
}

impl Scalar {
    /// A short, stable label for the variant, used in diagnostics.
    pub(crate) fn type_str(&self) -> &'static str {
        match self {
            Scalar::Null => "null",
            Scalar::Bool(_) => "bool",
            Scalar::I8(_) => "i8",
            Scalar::I16(_) => "i16",
            Scalar::I32(_) => "i32",
            Scalar::I64(_) => "i64",
            Scalar::I128(_) => "i128",
            Scalar::U8(_) => "u8",
            Scalar::U16(_) => "u16",
            Scalar::U32(_) => "u32",
            Scalar::U64(_) => "u64",
            Scalar::U128(_) => "u128",
            Scalar::F32(_) => "f32",
            Scalar::F64(_) => "f64",
            Scalar::Str(_) => "str",
            Scalar::Bytes(_) => "bytes",
            Scalar::Uuid(_) => "uuid",
            Scalar::Date(_) => "date",
            Scalar::Time(_) => "time",
            Scalar::DateTime(_) => "datetime",
            Scalar::Duration(_) => "duration",
            Scalar::StdDuration(_) => "std_duration",
            Scalar::SystemTime(_) => "system_time",
            Scalar::Ipv4Addr(_) => "ipv4_addr",
            Scalar::Ipv6Addr(_) => "ipv6_addr",
            Scalar::SocketAddrV4(_) => "socket_addr_v4",
            Scalar::SocketAddrV6(_) => "socket_addr_v6",
            Scalar::FKey(_) => "fkey",
            #[cfg(feature = "bigint-as-scalar")]
            Scalar::BigInt(_) => "bigint",
            #[cfg(feature = "bigfloat-as-scalar")]
            Scalar::BigFloat(_) => "bigfloat",
            #[cfg(feature = "rational-as-scalar")]
            Scalar::Rational(_) => "rational",
        }
    }

    /// What a database that stores it must require of the releases that read it.
    pub(crate) fn needs(&self) -> Needs {
        match self {
            Scalar::FKey(_) => Needs::FOREIGN_KEYS,
            Scalar::StdDuration(_)
            | Scalar::SystemTime(_)
            | Scalar::Ipv4Addr(_)
            | Scalar::Ipv6Addr(_)
            | Scalar::SocketAddrV4(_)
            | Scalar::SocketAddrV6(_) => Needs::STANDARD_SCALARS,
            _ => Needs::NONE,
        }
    }

    /// Appends the storage encoding of the [`Str`](Scalar::Str) that would hold `text`.
    pub(crate) fn encode_text(buf: &mut Vec<u8>, text: &str) {
        buf.push(tag::STR);
        codec::put_bytes(buf, text.as_bytes());
    }

    /// Appends the storage encoding of the [`Bytes`](Scalar::Bytes) that would hold `bytes`.
    pub(crate) fn encode_bytes(buf: &mut Vec<u8>, bytes: &[u8]) {
        buf.push(tag::BYTES);
        codec::put_bytes(buf, bytes);
    }

    /// The tag of a text whose length takes `width` bytes, 1 to 4: the length follows, then the text.
    #[inline]
    pub(crate) fn short_text_tag(width: usize) -> u8 {
        tag::SHORT_STR + (width - 1) as u8
    }

    /// The tag of bytes whose length takes `width` bytes, 1 to 4: the length follows, then the bytes.
    #[inline]
    pub(crate) fn short_bytes_tag(width: usize) -> u8 {
        tag::SHORT_BYTES + (width - 1) as u8
    }

    /// Appends the exact (round-trippable) storage encoding of this scalar.
    pub(crate) fn encode(&self, buf: &mut Vec<u8>) {
        match self {
            Scalar::Null => buf.push(tag::NULL),
            Scalar::Bool(v) => {
                buf.push(tag::BOOL);
                buf.push(u8::from(*v));
            }
            Scalar::I8(v) => {
                buf.push(tag::I8);
                buf.extend_from_slice(&v.to_be_bytes());
            }
            Scalar::I16(v) => {
                buf.push(tag::I16);
                buf.extend_from_slice(&v.to_be_bytes());
            }
            Scalar::I32(v) => {
                buf.push(tag::I32);
                buf.extend_from_slice(&v.to_be_bytes());
            }
            Scalar::I64(v) => {
                buf.push(tag::I64);
                buf.extend_from_slice(&v.to_be_bytes());
            }
            Scalar::I128(v) => {
                buf.push(tag::I128);
                buf.extend_from_slice(&v.to_be_bytes());
            }
            Scalar::U8(v) => {
                buf.push(tag::U8);
                buf.push(*v);
            }
            Scalar::U16(v) => {
                buf.push(tag::U16);
                buf.extend_from_slice(&v.to_be_bytes());
            }
            Scalar::U32(v) => {
                buf.push(tag::U32);
                buf.extend_from_slice(&v.to_be_bytes());
            }
            Scalar::U64(v) => {
                buf.push(tag::U64);
                buf.extend_from_slice(&v.to_be_bytes());
            }
            Scalar::U128(v) => {
                buf.push(tag::U128);
                buf.extend_from_slice(&v.to_be_bytes());
            }
            Scalar::F32(v) => {
                buf.push(tag::F32);
                buf.extend_from_slice(&v.to_be_bytes());
            }
            Scalar::F64(v) => {
                buf.push(tag::F64);
                buf.extend_from_slice(&v.to_be_bytes());
            }
            Scalar::Str(v) => Self::encode_text(buf, v),
            Scalar::Bytes(v) => Self::encode_bytes(buf, v),
            Scalar::Uuid(v) => {
                buf.push(tag::UUID);
                buf.extend_from_slice(v.as_bytes());
            }
            Scalar::Date(v) => {
                buf.push(tag::DATE);
                buf.extend_from_slice(&day_number(*v).to_be_bytes());
            }
            Scalar::Time(v) => {
                let (seconds, nanos) = time_parts(*v);

                buf.push(tag::TIME);
                buf.extend_from_slice(&seconds.to_be_bytes());
                buf.extend_from_slice(&nanos.to_be_bytes());
            }
            Scalar::DateTime(v) => {
                let (day, seconds, nanos) = instant_parts(*v);

                buf.push(tag::DATETIME);
                buf.extend_from_slice(&day.to_be_bytes());
                buf.extend_from_slice(&seconds.to_be_bytes());
                buf.extend_from_slice(&nanos.to_be_bytes());
            }
            Scalar::Duration(v) => {
                buf.push(tag::DURATION);
                buf.extend_from_slice(&v.as_secs().to_be_bytes());
                buf.extend_from_slice(&v.subsec_nanos().to_be_bytes());
            }
            Scalar::StdDuration(v) => {
                buf.push(tag::STD_DURATION);
                buf.extend_from_slice(&v.as_secs().to_be_bytes());
                buf.extend_from_slice(&v.subsec_nanos().to_be_bytes());
            }
            Scalar::SystemTime(v) => {
                buf.push(tag::SYSTEM_TIME);
                buf.extend_from_slice(&v.to_be_bytes());
            }
            Scalar::Ipv4Addr(v) => {
                buf.push(tag::IPV4_ADDR);
                buf.extend_from_slice(&v.octets());
            }
            Scalar::Ipv6Addr(v) => {
                buf.push(tag::IPV6_ADDR);
                buf.extend_from_slice(&v.octets());
            }
            Scalar::SocketAddrV4(v) => {
                buf.push(tag::SOCKET_ADDR_V4);
                put_socket_addr_v4(buf, *v);
            }
            Scalar::SocketAddrV6(v) => {
                buf.push(tag::SOCKET_ADDR_V6);
                put_socket_addr_v6(buf, v);
            }
            Scalar::FKey(v) => {
                buf.push(tag::FKEY);
                v.encode(buf);
            }
            #[cfg(feature = "bigint-as-scalar")]
            Scalar::BigInt(v) => {
                buf.push(tag::BIG_INT);
                codec::put_bytes(buf, &v.to_signed_bytes_be());
            }
            #[cfg(feature = "bigfloat-as-scalar")]
            Scalar::BigFloat(v) => {
                encode_float(buf, v);
            }
            #[cfg(feature = "rational-as-scalar")]
            Scalar::Rational(v) => {
                buf.push(tag::BIG_RATIONAL);
                codec::put_bytes(buf, &v.numer().to_signed_bytes_be());
                codec::put_bytes(buf, &v.denom().to_signed_bytes_be());
            }
        }
    }

    /// Whether `tag` is that of [`Null`](Scalar::Null).
    #[cfg(feature = "serde")]
    pub(crate) fn is_null_tag(tag: u8) -> bool {
        tag == tag::NULL
    }

    /// Decodes the scalar whose tag is `tag`, from what follows it in `r`:
    /// one written by [`Scalar::encode`], or a text or bytes behind a short length.
    pub(crate) fn decode(tag: u8, r: &mut Reader<'_>) -> AdbResult<Scalar> {
        let scalar = match tag {
            tag::NULL => Scalar::Null,
            tag::BOOL => Scalar::Bool(r.u8()? != 0),
            tag::I8 => Scalar::I8(i8::from_be_bytes(r.array()?)),
            tag::I16 => Scalar::I16(i16::from_be_bytes(r.array()?)),
            tag::I32 => Scalar::I32(i32::from_be_bytes(r.array()?)),
            tag::I64 => Scalar::I64(i64::from_be_bytes(r.array()?)),
            tag::I128 => Scalar::I128(i128::from_be_bytes(r.array()?)),
            tag::U8 => Scalar::U8(r.u8()?),
            tag::U16 => Scalar::U16(u16::from_be_bytes(r.array()?)),
            tag::U32 => Scalar::U32(r.u32()?),
            tag::U64 => Scalar::U64(r.u64()?),
            tag::U128 => Scalar::U128(u128::from_be_bytes(r.array()?)),
            tag::F32 => Scalar::F32(f32::from_be_bytes(r.array()?)),
            tag::F64 => Scalar::F64(f64::from_be_bytes(r.array()?)),
            tag::STR => Self::decode_text(r.bytes()?)?,
            tag::BYTES => Scalar::Bytes(r.bytes()?.to_vec()),
            tag::SHORT_STR => Self::decode_text(r.short_bytes()?)?,
            tag::SHORT_STR..=tag::SHORT_STR_LAST => {
                Self::decode_text(r.bytes_behind(usize::from(tag - tag::SHORT_STR) + 1)?)?
            }
            tag::SHORT_BYTES..=tag::SHORT_BYTES_LAST => {
                Scalar::Bytes(r.bytes_behind(usize::from(tag - tag::SHORT_BYTES) + 1)?.to_vec())
            }
            tag::UUID => Scalar::Uuid(Uuid::from_bytes(r.array()?)),
            tag::DATE => Scalar::Date(decode_date(r)?),
            tag::TIME => Scalar::Time(decode_time(r)?),
            tag::DATETIME => Scalar::DateTime(decode_instant(r)?),
            tag::DURATION => Scalar::Duration(decode_duration(r)?),
            tag::FKEY => Scalar::FKey(FKey::decode(r)?),
            tag::STD_DURATION => Scalar::StdDuration(decode_std_duration(r)?),
            tag::SYSTEM_TIME => Scalar::SystemTime(i128::from_be_bytes(r.array()?)),
            tag::IPV4_ADDR => Scalar::Ipv4Addr(Ipv4Addr::from(r.array::<4>()?)),
            tag::IPV6_ADDR => Scalar::Ipv6Addr(Ipv6Addr::from(r.array::<16>()?)),
            tag::SOCKET_ADDR_V4 => Scalar::SocketAddrV4(decode_socket_addr_v4(r)?),
            tag::SOCKET_ADDR_V6 => return Self::decode_boxed_addr(r),
            #[cfg(feature = "bigint-as-scalar")]
            tag::BIG_INT => Scalar::BigInt(BigInt::from_signed_bytes_be(r.bytes()?)),
            #[cfg(feature = "bigfloat-as-scalar")]
            tag::BIG_FLOAT_ZERO => Scalar::BigFloat(FLOAT_ZERO),
            #[cfg(feature = "bigfloat-as-scalar")]
            tag::BIG_FLOAT_NAN => Scalar::BigFloat(FLOAT_NAN),
            #[cfg(feature = "bigfloat-as-scalar")]
            tag::BIG_FLOAT_INF_POS => Scalar::BigFloat(INF_POS),
            #[cfg(feature = "bigfloat-as-scalar")]
            tag::BIG_FLOAT_INF_NEG => Scalar::BigFloat(INF_NEG),
            #[cfg(feature = "bigfloat-as-scalar")]
            tag::BIG_FLOAT_POS => {
                let exponent = i8::from_be_bytes(r.array()?);
                let mantissa = r.bytes()?;

                Scalar::BigFloat(BigFloat::from_bytes(mantissa, 1, exponent))
            }
            #[cfg(feature = "bigfloat-as-scalar")]
            tag::BIG_FLOAT_NEG => {
                let exponent = i8::from_be_bytes(r.array()?);
                let mantissa = r.bytes()?;

                Scalar::BigFloat(BigFloat::from_bytes(mantissa, -1, exponent))
            }
            #[cfg(feature = "rational-as-scalar")]
            tag::BIG_RATIONAL => Scalar::Rational(decode_rational(r)?),
            other => return Err(AdbError::Corrupt(format!("unknown scalar tag {other}"))),
        };

        Ok(scalar)
    }

    /// The [`Str`](Scalar::Str) that holds `bytes`, a text.
    #[inline]
    fn decode_text(bytes: &[u8]) -> AdbResult<Scalar> {
        let text =
            std::str::from_utf8(bytes).map_err(|_| AdbError::Corrupt("invalid utf-8 in string scalar".into()))?;

        Ok(Scalar::Str(text.to_string()))
    }

    /// Decodes a [`SocketAddrV6`](Scalar::SocketAddrV6), past its tag.
    ///
    /// It stands apart from [`decode`](Self::decode), which would make room for a box, and tell that it may drop one,
    /// on the way to every other scalar.
    #[inline(never)]
    fn decode_boxed_addr(r: &mut Reader<'_>) -> AdbResult<Scalar> {
        decode_socket_addr_v6(r).map(|addr| Scalar::SocketAddrV6(Box::new(addr)))
    }
}

#[cfg(feature = "bigfloat-as-scalar")]
fn encode_float(buf: &mut Vec<u8>, v: &BigFloat) {
    // The special values each get their own tag; only finite, non-zero numbers
    // carry a sign/exponent/mantissa body. The order of the checks matters:
    // `is_negative`/`is_zero` are false for NaN, and a sign test alone cannot
    // distinguish the two infinities.
    if v.is_nan() {
        buf.push(tag::BIG_FLOAT_NAN);
        return;
    }

    if v.is_inf_pos() {
        buf.push(tag::BIG_FLOAT_INF_POS);
        return;
    }

    if v.is_inf_neg() {
        buf.push(tag::BIG_FLOAT_INF_NEG);
        return;
    }

    if v.is_zero() {
        buf.push(tag::BIG_FLOAT_ZERO);
        return;
    }

    let sign = if v.is_negative() {
        tag::BIG_FLOAT_NEG
    } else {
        tag::BIG_FLOAT_POS
    };

    let mantissa = {
        let mut mantissa = vec![0u8; v.get_mantissa_len()];
        v.get_mantissa_bytes(&mut mantissa);
        mantissa
    };

    buf.push(sign);
    buf.extend_from_slice(&v.get_exponent().to_be_bytes());
    codec::put_bytes(buf, &mantissa);
}

#[cfg(test)]
mod tests {
    use std::{assert_matches, collections::BTreeSet};

    use jiff::civil::{date, time};

    use super::*;
    use crate::{
        codec::{Depth, Layout},
        AKey,
        Value,
    };

    /// The scalar that `bytes` hold, its tag first.
    fn decoded(bytes: &[u8]) -> AdbResult<Scalar> {
        let mut reader = Reader::new(bytes);
        let tag = reader.u8()?;
        let scalar = Scalar::decode(tag, &mut reader)?;

        assert!(reader.is_empty(), "trailing bytes for {scalar:?}");

        Ok(scalar)
    }

    fn roundtrip(scalar: Scalar) {
        let mut buf = Vec::new();
        scalar.encode(&mut buf);

        assert_eq!(decoded(&buf).unwrap(), scalar);

        // In a leaf too, whose second version takes a bit of the tag for itself: no tag may have it.
        assert!(buf[0] < 0x80, "{scalar:?}");
        let value = Value::Leaf(scalar);
        for layout in Layout::ALL {
            let blob = codec::encode(&value, layout, Depth::default()).unwrap();

            assert_eq!(codec::decode(&blob, Depth::default()).unwrap(), value, "{layout:?}");
        }
    }

    #[test]
    fn scalar_roundtrips() {
        roundtrip(Scalar::Null);
        roundtrip(Scalar::Bool(true));
        roundtrip(Scalar::Bool(false));
        roundtrip(Scalar::I8(-8));
        roundtrip(Scalar::I16(-1600));
        roundtrip(Scalar::I32(-42));
        roundtrip(Scalar::I64(-64));
        roundtrip(Scalar::I128(i128::MIN));
        roundtrip(Scalar::U8(200));
        roundtrip(Scalar::U16(60000));
        roundtrip(Scalar::U32(u32::MAX));
        roundtrip(Scalar::U64(u64::MAX));
        roundtrip(Scalar::U128(u128::MAX));
        roundtrip(Scalar::F32(-1.5));
        roundtrip(Scalar::F64(-1.5));
        roundtrip(Scalar::Str(String::from("héllo/[world]")));
        roundtrip(Scalar::Bytes(vec![0, 1, 2, 255]));
        roundtrip(Scalar::Uuid(Uuid::from_u128(0x1234_5678)));
        roundtrip(Scalar::Date(date(2026, 6, 21)));
        roundtrip(Scalar::Time(time(23, 59, 59, 250_000_000)));
        roundtrip(Scalar::DateTime(Timestamp::UNIX_EPOCH));
        roundtrip(Scalar::Duration(SignedDuration::from_millis(-90_500)));
        roundtrip(Scalar::Duration(SignedDuration::from_nanos(1)));
        roundtrip(Scalar::FKey(link("users")));
        roundtrip(Scalar::FKey(link("$table-12")));

        for (scalar, _) in of_the_standard_library() {
            roundtrip(scalar);
        }
    }

    /// Scalars of each type of the standard library that has one of its own, with the bytes that store them.
    fn of_the_standard_library() -> Vec<(Scalar, Vec<u8>)> {
        let ipv6 = Ipv6Addr::new(0xFE80, 0, 0, 0, 0, 0, 0, 1);
        let ipv6_bytes = [0xFE, 0x80, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1];

        vec![
            (Scalar::StdDuration(Duration::ZERO), encoded(30, &[&[0; 12]])),
            (
                Scalar::StdDuration(Duration::from_millis(90_500)),
                encoded(30, &[&[0, 0, 0, 0, 0, 0, 0, 90], &[29, 205, 101, 0]]),
            ),
            (
                Scalar::StdDuration(Duration::MAX),
                encoded(30, &[&[255; 8], &999_999_999_u32.to_be_bytes()]),
            ),
            (Scalar::SystemTime(0), encoded(31, &[&[0; 16]])),
            (Scalar::SystemTime(-1), encoded(31, &[&[255; 16]])),
            (
                Scalar::SystemTime(1_782_045_015_000_000_001),
                encoded(31, &[&[0; 8], &[24, 187, 24, 127, 220, 212, 166, 1]]),
            ),
            (Scalar::SystemTime(i128::MAX), encoded(31, &[&[127], &[255; 15]])),
            (Scalar::SystemTime(i128::MIN), encoded(31, &[&[128], &[0; 15]])),
            (
                Scalar::Ipv4Addr(Ipv4Addr::new(192, 168, 0, 1)),
                encoded(32, &[&[192, 168, 0, 1]]),
            ),
            (Scalar::Ipv6Addr(ipv6), encoded(33, &[&ipv6_bytes])),
            (
                Scalar::SocketAddrV4(SocketAddrV4::new(Ipv4Addr::new(192, 168, 0, 1), 8080)),
                encoded(34, &[&[192, 168, 0, 1], &[31, 144]]),
            ),
            (
                Scalar::SocketAddrV6(Box::new(SocketAddrV6::new(ipv6, 8080, 7, 3))),
                encoded(35, &[&ipv6_bytes, &[31, 144], &[0, 0, 0, 7], &[0, 0, 0, 3]]),
            ),
        ]
    }

    #[test]
    fn a_scalar_of_the_standard_library_is_stored_under_a_tag_of_its_type() {
        for (scalar, bytes) in of_the_standard_library() {
            let mut buf = Vec::new();
            scalar.encode(&mut buf);

            assert_eq!(buf, bytes, "{scalar:?}");
            assert_eq!(scalar.needs(), Needs::STANDARD_SCALARS, "{scalar:?}");

            // One that is cut short is none.
            for len in 0..bytes.len() {
                let refused = decoded(&bytes[..len]);

                assert_matches!(refused, Err(AdbError::Corrupt(_)), "{len} bytes of {scalar:?}");
            }
        }

        assert_eq!(Scalar::FKey(link("users")).needs(), Needs::FOREIGN_KEYS);
        assert_eq!(Scalar::Duration(SignedDuration::ZERO).needs(), Needs::NONE);
    }

    /// The link to what has the key 7 in `table`.
    fn link(table: &str) -> FKey {
        FKey::recorded(table, AKey::from(7_u128)).unwrap()
    }

    /// The bytes that ArborDb 1.0 wrote, which took its dates and its times from `chrono`.
    #[test]
    fn dates_and_times_keep_the_bytes_of_arbordb_1_0() {
        let quarter_past = Timestamp::constant(1_782_045_015, 1);
        let before_the_epoch = Timestamp::constant(0, -750_000_000);

        for (scalar, bytes) in [
            (Scalar::Date(date(2026, 6, 21)), &[17, 0, 11, 73, 204][..]),
            (Scalar::Date(date(-44, 3, 15)), &[17, 255, 255, 192, 22]),
            (
                Scalar::Time(time(23, 59, 59, 250_000_000)),
                &[18, 0, 1, 81, 127, 14, 230, 178, 128],
            ),
            (
                Scalar::DateTime(quarter_past),
                &[19, 0, 11, 73, 204, 0, 0, 175, 215, 0, 0, 0, 1],
            ),
            (
                Scalar::DateTime(before_the_epoch),
                &[19, 0, 10, 249, 58, 0, 1, 81, 127, 14, 230, 178, 128],
            ),
            (
                Scalar::Duration(SignedDuration::from_millis(-90_500)),
                &[20, 255, 255, 255, 255, 255, 255, 255, 166, 226, 50, 155, 0],
            ),
        ] {
            let mut buf = Vec::new();
            scalar.encode(&mut buf);

            assert_eq!(buf, bytes, "{scalar:?}");
            assert_eq!(decoded(bytes).unwrap(), scalar);
        }
    }

    /// `chrono` held them, and ArborDb 1.0 wrote these bytes.
    #[test]
    fn decode_rejects_the_dates_and_the_times_that_jiff_does_not_hold() {
        for (what, bytes) in [
            ("10000-01-01", &[17, 0, 55, 185, 220][..]),
            ("-10000-12-31", &[17, 255, 200, 68, 183]),
            ("23:59:60.5", &[18, 0, 1, 81, 127, 89, 104, 47, 0]),
            ("12:00:60", &[18, 0, 0, 168, 251, 59, 154, 202, 0]),
            (
                "9999-12-31T23:59:59Z",
                &[19, 0, 55, 185, 219, 0, 1, 81, 127, 0, 0, 0, 0],
            ),
            (
                "2016-12-31T23:59:60Z",
                &[19, 0, 11, 60, 73, 0, 1, 81, 127, 59, 154, 202, 0],
            ),
        ] {
            let refused = decoded(bytes);

            assert_matches!(refused, Err(AdbError::Corrupt(_)), "{what}");
        }
    }

    #[test]
    fn type_str_labels_every_base_variant() {
        assert_eq!(Scalar::Null.type_str(), "null");
        assert_eq!(Scalar::Bool(true).type_str(), "bool");
        assert_eq!(Scalar::I8(0).type_str(), "i8");
        assert_eq!(Scalar::I16(0).type_str(), "i16");
        assert_eq!(Scalar::I32(0).type_str(), "i32");
        assert_eq!(Scalar::I64(0).type_str(), "i64");
        assert_eq!(Scalar::I128(0).type_str(), "i128");
        assert_eq!(Scalar::U8(0).type_str(), "u8");
        assert_eq!(Scalar::U16(0).type_str(), "u16");
        assert_eq!(Scalar::U32(0).type_str(), "u32");
        assert_eq!(Scalar::U64(0).type_str(), "u64");
        assert_eq!(Scalar::U128(0).type_str(), "u128");
        assert_eq!(Scalar::F32(0.0).type_str(), "f32");
        assert_eq!(Scalar::F64(0.0).type_str(), "f64");
        assert_eq!(Scalar::Str(String::new()).type_str(), "str");
        assert_eq!(Scalar::Bytes(vec![]).type_str(), "bytes");
        assert_eq!(Scalar::Uuid(Uuid::nil()).type_str(), "uuid");
        assert_eq!(Scalar::Date(date(2000, 1, 1)).type_str(), "date");
        assert_eq!(Scalar::Time(Time::midnight()).type_str(), "time");
        assert_eq!(Scalar::DateTime(Timestamp::UNIX_EPOCH).type_str(), "datetime");
        assert_eq!(Scalar::Duration(SignedDuration::ZERO).type_str(), "duration");
        assert_eq!(Scalar::FKey(link("users")).type_str(), "fkey");

        let names = of_the_standard_library()
            .iter()
            .map(|(scalar, _)| scalar.type_str())
            .collect::<BTreeSet<_>>();
        assert_eq!(
            Vec::from_iter(names),
            [
                "ipv4_addr",
                "ipv6_addr",
                "socket_addr_v4",
                "socket_addr_v6",
                "std_duration",
                "system_time",
            ]
        );
    }

    #[test]
    fn decode_rejects_an_unknown_tag() {
        assert_matches!(decoded(&[0xFF]), Err(AdbError::Corrupt(_)));
    }

    #[test]
    fn decode_rejects_invalid_utf8_in_a_string() {
        let mut buf = vec![tag::STR];
        codec::put_bytes(&mut buf, &[0xFF, 0xFE]);

        let err = decoded(&buf).unwrap_err();
        assert_matches!(err, AdbError::Corrupt(_));
    }

    #[test]
    fn decode_rejects_a_link_to_no_table_of_the_application() {
        let mut stored = Vec::new();
        Scalar::FKey(link("users")).encode(&mut stored);
        assert_eq!(stored, encoded(tag::FKEY, &[&[0, 0, 0, 5], b"users", &[0; 15], &[7]]));

        for table in [&b""[..], b"$metadata", b"\xFF\xFE"] {
            let bytes = encoded(tag::FKEY, &[&(table.len() as u32).to_be_bytes(), table, &[0; 16]]);
            let refused = decoded(&bytes);

            assert_matches!(refused, Err(AdbError::Corrupt(_)), "{table:?}");
        }

        // One that is cut short, or whose table is longer than the bytes left.
        for len in 0..stored.len() {
            let refused = decoded(&stored[..len]);

            assert_matches!(refused, Err(AdbError::Corrupt(_)), "{len} bytes");
        }
    }

    /// The encoding of a scalar, from its tag and the parts of its body.
    fn encoded(tag: u8, parts: &[&[u8]]) -> Vec<u8> {
        let mut buf = vec![tag];
        for part in parts {
            buf.extend_from_slice(part);
        }

        buf
    }

    #[test]
    fn decode_rejects_a_date_a_time_or_a_duration_out_of_its_range() {
        let day = 1_i32.to_be_bytes();
        let zero = [0; 4];

        let cases = [
            // A day before the first one, or after the last one.
            encoded(tag::DATE, &[&i32::MIN.to_be_bytes()]),
            encoded(tag::DATE, &[&i32::MAX.to_be_bytes()]),
            encoded(tag::DATETIME, &[&i32::MAX.to_be_bytes(), &zero, &zero]),
            // A second, or a nanosecond, past the end of the day.
            encoded(tag::DATETIME, &[&day, &86_400_u32.to_be_bytes(), &zero]),
            encoded(tag::TIME, &[&86_400_u32.to_be_bytes(), &zero]),
            encoded(tag::TIME, &[&zero, &2_000_000_000_u32.to_be_bytes()]),
            // As many seconds as a duration holds, then the nanoseconds of one more.
            encoded(
                tag::DURATION,
                &[&i64::MAX.to_be_bytes(), &1_000_000_000_i32.to_be_bytes()],
            ),
            encoded(
                tag::DURATION,
                &[&i64::MIN.to_be_bytes(), &(-1_000_000_000_i32).to_be_bytes()],
            ),
            // One of the standard library never holds the nanoseconds of a second more, wherever its seconds stand.
            encoded(tag::STD_DURATION, &[&[0; 8], &1_000_000_000_u32.to_be_bytes()]),
            encoded(tag::STD_DURATION, &[&[255; 8], &[255; 4]]),
        ];

        for bytes in cases {
            let refused = decoded(&bytes);

            assert_matches!(refused, Err(AdbError::Corrupt(_)), "{bytes:?}");
        }

        // The first and the last of each are read back.
        for (first, last) in [
            (Scalar::Date(Date::MIN), Scalar::Date(Date::MAX)),
            (Scalar::Time(Time::MIN), Scalar::Time(Time::MAX)),
            (Scalar::DateTime(Timestamp::MIN), Scalar::DateTime(Timestamp::MAX)),
            (
                Scalar::Duration(SignedDuration::MIN),
                Scalar::Duration(SignedDuration::MAX),
            ),
        ] {
            roundtrip(first);
            roundtrip(last);
        }
    }

    #[cfg(feature = "bigint-as-scalar")]
    #[test]
    fn bigint_scalar_roundtrips() {
        let big = BigInt::parse_bytes(b"123456789012345678901234567890", 10).unwrap();

        roundtrip(Scalar::BigInt(BigInt::from(0)));
        roundtrip(Scalar::BigInt(BigInt::from(127)));
        roundtrip(Scalar::BigInt(BigInt::from(128)));
        roundtrip(Scalar::BigInt(BigInt::from(-129)));
        roundtrip(Scalar::BigInt(big.clone()));
        roundtrip(Scalar::BigInt(-big));
        assert_eq!(Scalar::BigInt(BigInt::from(0)).type_str(), "bigint");
    }

    #[cfg(feature = "rational-as-scalar")]
    #[test]
    fn rational_scalar_roundtrips() {
        use num_bigint::BigInt;

        roundtrip(Scalar::Rational(BigRational::new(BigInt::from(0), BigInt::from(1))));
        roundtrip(Scalar::Rational(BigRational::new(BigInt::from(1), BigInt::from(3))));
        roundtrip(Scalar::Rational(BigRational::new(BigInt::from(-7), BigInt::from(2))));
        assert_eq!(
            Scalar::Rational(BigRational::new(BigInt::from(0), BigInt::from(1))).type_str(),
            "rational"
        );
    }

    #[cfg(feature = "rational-as-scalar")]
    #[test]
    fn decode_rejects_a_rational_over_zero() {
        // One over zero, then one whose parts have no byte: zero over zero.
        for bytes in [
            encoded(tag::BIG_RATIONAL, &[&[0, 0, 0, 1, 1], &[0, 0, 0, 1, 0]]),
            encoded(tag::BIG_RATIONAL, &[&[0; 4], &[0; 4]]),
        ] {
            let refused = decoded(&bytes);

            assert_matches!(refused, Err(AdbError::Corrupt(_)), "{bytes:?}");
        }
    }

    #[cfg(feature = "bigfloat-as-scalar")]
    #[test]
    fn bigfloat_scalar_roundtrips() {
        // Finite values and infinities compare by value, so `assert_eq` is meaningful.
        roundtrip(Scalar::BigFloat(FLOAT_ZERO));
        roundtrip(Scalar::BigFloat(BigFloat::from_f64(123.42)));
        roundtrip(Scalar::BigFloat(BigFloat::from_f64(-123.42)));
        roundtrip(Scalar::BigFloat(INF_POS));
        roundtrip(Scalar::BigFloat(INF_NEG));
        assert_eq!(Scalar::BigFloat(FLOAT_ZERO).type_str(), "bigfloat");

        // NaN never equals itself, so check the decoded flavour explicitly.
        let mut buf = Vec::new();
        Scalar::BigFloat(FLOAT_NAN).encode(&mut buf);

        let decoded = decoded(&buf).expect("decode");
        assert_matches!(decoded, Scalar::BigFloat(f) if f.is_nan());
    }
}
