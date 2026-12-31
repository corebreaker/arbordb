//! [`KeyReader`] — the scalars that an index key holds, read back from their encoding.

use std::net::{Ipv4Addr, Ipv6Addr};

use uuid::Uuid;

#[cfg(any(feature = "bigint-as-scalar", feature = "rational-as-scalar"))]
use num_bigint::{BigInt, BigUint, Sign};

#[cfg(feature = "bigfloat-as-scalar")]
use num_bigfloat::{BigFloat, INF_NEG, INF_POS, NAN, ZERO};

use super::tag;
use crate::{
    codec::Reader,
    data::Scalar,
    error::{AdbError, AdbResult},
    net::{decode_socket_addr_v4, decode_socket_addr_v6, SOCKET_ADDR_V4_LEN, SOCKET_ADDR_V6_LEN},
    time::{decode_date, decode_instant, decode_std_duration, decode_time, duration_of_nanos},
    AKey,
    FKey,
};

#[cfg(feature = "rational-as-scalar")]
use crate::data::rational::BigRational;

/// How many digits a `BigFloat` holds at most.
#[cfg(feature = "bigfloat-as-scalar")]
const FLOAT_DIGITS: usize = 40;

/// A cursor over the columns of an index key, which reads back the scalar that each of them holds.
///
/// It reads what [`encode_scalar`](super::encode_scalar) wrote, and trusts none of it:
/// whatever the bytes of the key, each read ends with a scalar, or with [`Corrupt`](AdbError::Corrupt),
/// and makes room for no more bytes than are left.
pub(crate) struct KeyReader<'k> {
    /// The bytes left to read.
    left: &'k [u8],
    /// What tells each byte from the one stored for it, by an exclusive or:
    /// `0xFF` where the key stores its complement, as it does in a descending column, or else `0x00`.
    mask: u8,
}

impl<'k> KeyReader<'k> {
    /// A cursor at the first column of a key, whose bytes past the id of its index are `columns`.
    pub(crate) fn new(columns: &'k [u8]) -> Self {
        Self {
            left: columns,
            mask: 0x00,
        }
    }

    /// The scalar of the next column, whose order is `descending` or not.
    pub(crate) fn scalar(&mut self, descending: bool) -> AdbResult<Scalar> {
        self.mask = if descending { 0xFF } else { 0x00 };

        let scalar = match self.u8()? {
            tag::NULL => Scalar::Null,
            tag::BOOL => Scalar::Bool(self.u8()? != 0),
            tag::I8 => Scalar::I8(i8::from_be_bytes(self.signed()?)),
            tag::I16 => Scalar::I16(i16::from_be_bytes(self.signed()?)),
            tag::I32 => Scalar::I32(i32::from_be_bytes(self.signed()?)),
            tag::I64 => Scalar::I64(i64::from_be_bytes(self.signed()?)),
            tag::I128 => Scalar::I128(i128::from_be_bytes(self.signed()?)),
            tag::U8 => Scalar::U8(self.u8()?),
            tag::U16 => Scalar::U16(u16::from_be_bytes(self.array()?)),
            tag::U32 => Scalar::U32(u32::from_be_bytes(self.array()?)),
            tag::U64 => Scalar::U64(u64::from_be_bytes(self.array()?)),
            tag::U128 => Scalar::U128(u128::from_be_bytes(self.array()?)),
            tag::F32 => Scalar::F32(float32(u32::from_be_bytes(self.array()?))),
            tag::F64 => Scalar::F64(float64(u64::from_be_bytes(self.array()?))),
            tag::STR => Scalar::Str(self.text()?),
            tag::BYTES => Scalar::Bytes(self.bytes()?),
            tag::UUID => Scalar::Uuid(Uuid::from_bytes(self.array()?)),
            // Past the sign of the day, each has the parts that storage holds.
            tag::DATE => Scalar::Date(decode_date(&mut Reader::new(&self.signed::<4>()?))?),
            tag::TIME => Scalar::Time(decode_time(&mut Reader::new(&self.array::<8>()?))?),
            tag::DATETIME => Scalar::DateTime(decode_instant(&mut Reader::new(&self.signed::<12>()?))?),
            tag::DURATION => Scalar::Duration(duration_of_nanos(i128::from_be_bytes(self.signed()?))?),
            tag::FKEY => Scalar::FKey(FKey::recorded(&self.text()?, AKey::from_bytes(self.array()?))?),
            tag::STD_DURATION => Scalar::StdDuration(decode_std_duration(&mut Reader::new(&self.array::<12>()?))?),
            tag::SYSTEM_TIME => Scalar::SystemTime(i128::from_be_bytes(self.signed()?)),
            tag::IPV4_ADDR => Scalar::Ipv4Addr(Ipv4Addr::from(self.array::<4>()?)),
            tag::IPV6_ADDR => Scalar::Ipv6Addr(Ipv6Addr::from(self.array::<16>()?)),
            tag::SOCKET_ADDR_V4 => {
                let parts = self.array::<SOCKET_ADDR_V4_LEN>()?;

                Scalar::SocketAddrV4(decode_socket_addr_v4(&mut Reader::new(&parts))?)
            }
            tag::SOCKET_ADDR_V6 => {
                let parts = self.array::<SOCKET_ADDR_V6_LEN>()?;

                Scalar::SocketAddrV6(Box::new(decode_socket_addr_v6(&mut Reader::new(&parts))?))
            }
            #[cfg(feature = "bigint-as-scalar")]
            tag::BIG_INT => Scalar::BigInt(self.big_int()?),
            #[cfg(feature = "bigfloat-as-scalar")]
            tag::BIG_FLOAT_NEG_INF => Scalar::BigFloat(INF_NEG),
            #[cfg(feature = "bigfloat-as-scalar")]
            tag::BIG_FLOAT_NEG => Scalar::BigFloat(self.complemented(|key| key.big_float(-1))?),
            #[cfg(feature = "bigfloat-as-scalar")]
            tag::BIG_FLOAT_ZERO => Scalar::BigFloat(ZERO),
            #[cfg(feature = "bigfloat-as-scalar")]
            tag::BIG_FLOAT_POS => Scalar::BigFloat(self.big_float(1)?),
            #[cfg(feature = "bigfloat-as-scalar")]
            tag::BIG_FLOAT_POS_INF => Scalar::BigFloat(INF_POS),
            #[cfg(feature = "bigfloat-as-scalar")]
            tag::BIG_FLOAT_NAN => Scalar::BigFloat(NAN),
            #[cfg(feature = "rational-as-scalar")]
            tag::BIG_RATIONAL => Scalar::Rational(self.rational()?),
            other => return Err(unknown("scalar tag", other)),
        };

        Ok(scalar)
    }

    /// Whether the next column, whose order is `descending` or not, holds a `Null`, over which it then steps.
    pub(crate) fn steps_over_null(&mut self, descending: bool) -> bool {
        // One byte stands for a `Null`, and begins the encoding of no other scalar.
        let null = if descending { !tag::NULL } else { tag::NULL };

        match self.left.split_first() {
            Some((&byte, left)) if byte == null => {
                self.left = left;

                true
            }
            _ => false,
        }
    }

    /// The next `N` bytes.
    fn array<const N: usize>(&mut self) -> AdbResult<[u8; N]> {
        let (read, left) = self.left.split_first_chunk().ok_or_else(cut_short)?;
        self.left = left;

        Ok(read.map(|byte| byte ^ self.mask))
    }

    /// The next byte.
    fn u8(&mut self) -> AdbResult<u8> {
        self.array().map(u8::from_be_bytes)
    }

    /// The next `N` bytes, whose first one begins with the sign of an integer, which the encoding flips.
    fn signed<const N: usize>(&mut self) -> AdbResult<[u8; N]> {
        let mut read = self.array()?;
        read[0] ^= 0x80;

        Ok(read)
    }

    /// A string of bytes, up to the `0x00 0x01` that ends it: each `0x00 0xFF` on the way stands for a `0x00`.
    fn bytes(&mut self) -> AdbResult<Vec<u8>> {
        let mut bytes = Vec::new();

        loop {
            // The byte stored for a zero is the mask itself.
            let zero = self
                .left
                .iter()
                .position(|&byte| byte == self.mask)
                .ok_or_else(cut_short)?;

            bytes.extend(self.left[..zero].iter().map(|byte| byte ^ self.mask));
            self.left = &self.left[zero + 1..];

            match self.u8()? {
                0xFF => bytes.push(0x00),
                0x01 => return Ok(bytes),
                other => return Err(unknown("byte after a zero", other)),
            }
        }
    }

    /// A string of text.
    fn text(&mut self) -> AdbResult<String> {
        String::from_utf8(self.bytes()?).map_err(|_| AdbError::Corrupt("invalid utf-8 in an index key".into()))
    }

    /// What `read` reads where the encoding complements the bytes of a column once more than its order does,
    /// as it does those of a negative number.
    #[cfg(any(
        feature = "bigint-as-scalar",
        feature = "bigfloat-as-scalar",
        feature = "rational-as-scalar"
    ))]
    fn complemented<T>(&mut self, read: impl FnOnce(&mut Self) -> AdbResult<T>) -> AdbResult<T> {
        self.mask ^= 0xFF;
        let read = read(self)?;
        self.mask ^= 0xFF;

        Ok(read)
    }

    /// A non-negative integer: how many bytes its length takes, its length, then as many bytes, the highest first.
    #[cfg(any(feature = "bigint-as-scalar", feature = "rational-as-scalar"))]
    fn magnitude(&mut self) -> AdbResult<BigUint> {
        let mut len = 0_usize;
        for _ in 0..self.u8()? {
            // Past what a `usize` holds, the length is past the bytes that are left: a shift would drop its first ones.
            len = len.checked_mul(1 << 8).ok_or_else(cut_short)? | usize::from(self.u8()?);
        }

        let (read, left) = self.left.split_at_checked(len).ok_or_else(cut_short)?;
        self.left = left;

        Ok(BigUint::from_bytes_be(
            &read.iter().map(|byte| byte ^ self.mask).collect::<Vec<_>>(),
        ))
    }

    /// A signed integer: the class of its sign, then its magnitude, unless it is zero.
    #[cfg(any(feature = "bigint-as-scalar", feature = "rational-as-scalar"))]
    fn big_int(&mut self) -> AdbResult<BigInt> {
        match self.u8()? {
            tag::sign::NEG => Ok(BigInt::from_biguint(Sign::Minus, self.complemented(Self::magnitude)?)),
            tag::sign::ZERO => Ok(BigInt::ZERO),
            tag::sign::POS => Ok(BigInt::from_biguint(Sign::Plus, self.magnitude()?)),
            other => Err(unknown("sign", other)),
        }
    }

    /// A finite number other than zero, of the sign of `sign`: the exponent of its first digit, then its digits.
    #[cfg(feature = "bigfloat-as-scalar")]
    fn big_float(&mut self, sign: i8) -> AdbResult<BigFloat> {
        let first = i16::from_be_bytes(self.signed()?);
        let mut digits = self.bytes()?;

        // The exponent of the number is that of its last digit. The encoding drops the zeros that end its digits,
        // which raises that exponent, past those that a number has for the largest ones:
        // they take back as many zeros as they need.
        let mut exponent = i64::from(first) + 1 - digits.len() as i64;
        while exponent > i64::from(i8::MAX) && digits.len() < FLOAT_DIGITS {
            digits.push(0);
            exponent -= 1;
        }

        let exponent = i8::try_from(exponent)
            .map_err(|_| AdbError::Corrupt("out-of-range bigfloat scalar in an index key".into()))?;

        Ok(BigFloat::from_bytes(&digits, sign, exponent))
    }

    /// A rational: the terms of its continued fraction, the first of which alone may be negative,
    /// each followed by what tells whether another one comes. The bytes of those at an odd position are complemented.
    #[cfg(feature = "rational-as-scalar")]
    fn rational(&mut self) -> AdbResult<BigRational> {
        let mut terms = vec![self.big_int()?];

        loop {
            match self.u8()? {
                tag::term::CONTINUE => {}
                tag::term::STOP_ODD | tag::term::STOP_EVEN => break,
                other => return Err(unknown("byte after a term", other)),
            }

            let term = if terms.len() % 2 == 1 {
                self.complemented(Self::magnitude)?
            } else {
                self.magnitude()?
            };

            terms.push(BigInt::from(term));
        }

        // From the last term to the first, the value at each is that term, plus the inverse of the value at the next
        // one. Such a fraction is always in its lowest terms.
        let (mut numer, mut denom) = (BigInt::from(1), BigInt::ZERO);
        for term in terms.iter().rev() {
            denom += term * &numer;
            std::mem::swap(&mut numer, &mut denom);
        }

        // The encoder writes no term of zero but the first one, of which any other could make a division by zero.
        if denom == BigInt::ZERO {
            return Err(AdbError::Corrupt("a rational over zero in an index key".into()));
        }

        Ok(BigRational::new_raw(numer, denom))
    }
}

/// The number of which `ordered` is the total-order transform: every bit of a negative one is flipped,
/// and the sign bit alone of any other.
fn float64(ordered: u64) -> f64 {
    let sign = 1 << 63;

    f64::from_bits(if ordered & sign != 0 { ordered ^ sign } else { !ordered })
}

/// [`float64`], in 32 bits.
fn float32(ordered: u32) -> f32 {
    let sign = 1 << 31;

    f32::from_bits(if ordered & sign != 0 { ordered ^ sign } else { !ordered })
}

/// The refusal to read past the end of a key.
#[cold]
fn cut_short() -> AdbError {
    AdbError::Corrupt("an index key is cut short".into())
}

/// The refusal of `byte`, which no encoding writes where a key holds it, as a `what`.
#[cold]
fn unknown(what: &str, byte: u8) -> AdbError {
    AdbError::Corrupt(format!("unknown {what} {byte} in an index key"))
}

#[cfg(test)]
mod tests {
    use std::{
        assert_matches,
        net::{SocketAddrV4, SocketAddrV6},
        time::Duration,
    };

    use jiff::{
        civil::{date, time, Date, Time},
        SignedDuration,
        Timestamp,
    };

    use super::*;
    use crate::{codec::flipped, index::ordered::encode_scalar};

    /// Scalars of every type, among them the first and the last of each, and those whose encoding takes another form.
    fn samples() -> Vec<Scalar> {
        let mut samples = vec![
            Scalar::Null,
            Scalar::Bool(false),
            Scalar::Bool(true),
            Scalar::I8(i8::MIN),
            Scalar::I8(-1),
            Scalar::I8(i8::MAX),
            Scalar::I16(i16::MIN),
            Scalar::I16(300),
            Scalar::I32(i32::MIN),
            Scalar::I32(0),
            Scalar::I64(-64),
            Scalar::I64(i64::MAX),
            Scalar::I128(i128::MIN),
            Scalar::I128(i128::MAX),
            Scalar::U8(200),
            Scalar::U16(60_000),
            Scalar::U32(u32::MAX),
            Scalar::U64(u64::MAX),
            Scalar::U128(u128::MAX),
            Scalar::Uuid(Uuid::from_u128(0x1234_5678)),
            Scalar::Date(Date::MIN),
            Scalar::Date(date(2026, 6, 21)),
            Scalar::Date(Date::MAX),
            Scalar::Time(Time::MIN),
            Scalar::Time(time(23, 59, 59, 250_000_000)),
            Scalar::Time(Time::MAX),
            Scalar::DateTime(Timestamp::MIN),
            Scalar::DateTime(Timestamp::constant(0, -750_000_000)),
            Scalar::DateTime(Timestamp::MAX),
            Scalar::Duration(SignedDuration::MIN),
            Scalar::Duration(SignedDuration::from_millis(-90_500)),
            Scalar::Duration(SignedDuration::ZERO),
            Scalar::Duration(SignedDuration::MAX),
            Scalar::StdDuration(Duration::ZERO),
            Scalar::StdDuration(Duration::from_millis(90_500)),
            Scalar::StdDuration(Duration::MAX),
            Scalar::SystemTime(i128::MIN),
            Scalar::SystemTime(-1),
            Scalar::SystemTime(1_782_045_015_000_000_001),
            Scalar::SystemTime(i128::MAX),
            Scalar::Ipv4Addr(Ipv4Addr::UNSPECIFIED),
            Scalar::Ipv4Addr(Ipv4Addr::BROADCAST),
            Scalar::Ipv6Addr(Ipv6Addr::LOCALHOST),
            Scalar::SocketAddrV4(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 8080)),
            Scalar::SocketAddrV6(Box::new(SocketAddrV6::new(Ipv6Addr::LOCALHOST, 8080, 7, u32::MAX))),
        ];

        for number in [
            f64::NEG_INFINITY,
            f64::MIN,
            -1.5,
            -0.0,
            0.0,
            f64::MIN_POSITIVE,
            100.5,
            f64::INFINITY,
        ] {
            samples.push(Scalar::F64(number));
            samples.push(Scalar::F32(number as f32));
        }

        // A zero is escaped, by bytes that a string may hold as well, as it may hold their complements.
        for text in [
            "",
            "a",
            "héllo/[world]",
            "\0",
            "\0\0",
            "a\0b",
            "\u{1}",
            "\0\u{1}",
            "ab\0",
        ] {
            samples.push(Scalar::Str(String::from(text)));
            samples.push(Scalar::Bytes(text.as_bytes().to_vec()));
        }

        for bytes in [&[0xFF][..], &[0x00, 0xFF], &[0xFF, 0x00], &[0xFE, 0x01, 0x00]] {
            samples.push(Scalar::Bytes(bytes.to_vec()));
        }

        // So may the name of the table that a link leads to, and the key past it any bytes.
        for table in ["users", "$table-12", "\0", "a\0b"] {
            for key in [0, 1, u128::MAX] {
                samples.push(Scalar::FKey(FKey::recorded(table, AKey::from(key)).unwrap()));
            }
        }

        #[cfg(feature = "bigint-as-scalar")]
        samples.extend(big_ints().into_iter().map(Scalar::BigInt));

        #[cfg(feature = "bigfloat-as-scalar")]
        samples.extend(big_floats().into_iter().map(Scalar::BigFloat));

        #[cfg(feature = "rational-as-scalar")]
        samples.extend(rationals().into_iter().map(Scalar::Rational));

        samples
    }

    #[cfg(feature = "bigint-as-scalar")]
    fn big_ints() -> Vec<BigInt> {
        let mut numbers = vec![BigInt::ZERO];

        for magnitude in [1, 127, 128, 255, 256, u128::MAX] {
            numbers.extend([BigInt::from(magnitude), -BigInt::from(magnitude)]);
        }

        // The length of the last magnitude takes two bytes.
        numbers.push(BigInt::from(-7) << 3_000);

        numbers
    }

    #[cfg(feature = "bigfloat-as-scalar")]
    fn big_floats() -> Vec<BigFloat> {
        use num_bigfloat::{E, MAX, MIN, MIN_POSITIVE};

        let mut numbers = vec![INF_NEG, MIN, -E, ZERO, MIN_POSITIVE, E, MAX, INF_POS];

        // Without the zeros that end them, the digits of the largest ones have an exponent that no number has.
        for text in ["1e-128", "0.001", "1.5", "-1000", "1e127", "1e128", "-12e165"] {
            numbers.push(BigFloat::parse(text).unwrap());
        }

        numbers
    }

    #[cfg(feature = "rational-as-scalar")]
    fn rationals() -> Vec<BigRational> {
        [
            (0, 1),
            (1, 1),
            (-2, 1),
            (1, 2),
            (-1, 2),
            (-3, 2),
            (1, 100),
            (2, 3),
            (355, 113),
            (-355, 113),
            (i64::MAX, i64::MAX - 2),
        ]
        .map(|(numer, denom)| BigRational::new(BigInt::from(numer), BigInt::from(denom)))
        .to_vec()
    }

    /// The numbers that are none, each of which equals nothing, itself included.
    fn nans() -> Vec<Scalar> {
        vec![
            Scalar::F64(f64::NAN),
            Scalar::F64(-f64::NAN),
            Scalar::F32(f32::NAN),
            Scalar::F32(-f32::NAN),
            #[cfg(feature = "bigfloat-as-scalar")]
            Scalar::BigFloat(NAN),
        ]
    }

    /// The encoding of `scalar` in a column whose order is `descending` or not.
    fn encoded(scalar: &Scalar, descending: bool) -> Vec<u8> {
        let mut key = Vec::new();
        encode_scalar(&mut key, scalar, descending);

        key
    }

    #[test]
    fn a_key_gives_back_the_scalar_of_each_of_its_columns() {
        let samples = samples();
        let scalars = [samples.clone(), nans()].concat();

        // Every scalar in one key, in columns of either order: where one ends, the next one begins.
        for first in [false, true] {
            let mut key = Vec::new();
            for (position, scalar) in scalars.iter().enumerate() {
                encode_scalar(&mut key, scalar, first ^ (position % 3 == 0));
            }

            let mut reader = KeyReader::new(&key);
            let read = (0..scalars.len())
                .map(|position| reader.scalar(first ^ (position % 3 == 0)).unwrap())
                .collect::<Vec<_>>();

            assert!(reader.left.is_empty());
            assert_eq!(read[..samples.len()], samples);

            // Down to the sign of a zero, and to the bits of a number that is none.
            for (read, scalar) in read.iter().zip(&scalars) {
                assert_eq!(encoded(read, false), encoded(scalar, false), "{scalar:?}");
            }
        }
    }

    #[test]
    fn a_null_is_told_from_any_other_scalar_by_its_first_byte() {
        for scalar in [samples(), nans()].concat() {
            for descending in [false, true] {
                let key = encoded(&scalar, descending);
                let mut reader = KeyReader::new(&key);

                let is_null = reader.steps_over_null(descending);
                assert_eq!(is_null, scalar == Scalar::Null, "{scalar:?}");
                assert_eq!(reader.left.is_empty(), is_null);
            }
        }

        // No column is left to hold one.
        assert!(!KeyReader::new(&[]).steps_over_null(false));
    }

    #[test]
    fn a_read_ends_whichever_bit_of_a_key_flips_and_wherever_it_is_cut() {
        for scalar in samples() {
            for descending in [false, true] {
                let key = encoded(&scalar, descending);

                for flipped in flipped(&key) {
                    let read = KeyReader::new(&flipped).scalar(descending);

                    assert_matches!(read, Ok(_) | Err(AdbError::Corrupt(_)), "{flipped:?}");
                }

                for len in 0..key.len() {
                    let read = KeyReader::new(&key[..len]).scalar(descending);

                    assert_matches!(read, Err(AdbError::Corrupt(_)), "{len} bytes of {key:?}");
                }
            }
        }
    }

    #[cfg(feature = "bigint-as-scalar")]
    #[test]
    fn a_length_that_the_platform_does_not_hold_is_told_as_corrupted() {
        // The length of a number, which takes `bytes` bytes, then one byte of the number.
        // The last bytes of the length, all that a `usize` too narrow for it would keep, tell of one byte alone.
        for bytes in 2..=u8::MAX {
            let mut key = vec![tag::BIG_INT, tag::sign::POS, bytes, 1];
            key.resize(usize::from(bytes) + 2, 0);
            key.extend([1, 42]);

            let read = KeyReader::new(&key).scalar(false);
            assert_matches!(read, Err(AdbError::Corrupt(_)), "a length of {bytes} bytes");
        }
    }
}
