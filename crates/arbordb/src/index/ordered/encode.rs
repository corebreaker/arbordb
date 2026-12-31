//! [`encode_scalar`] — the encoding of a scalar in an index key.

#[cfg(any(feature = "bigint-as-scalar", feature = "rational-as-scalar"))]
use num_bigint::{BigInt, Sign};

#[cfg(feature = "bigfloat-as-scalar")]
use num_bigfloat::BigFloat;

use super::tag;
use crate::{
    data::Scalar,
    net::{put_socket_addr_v4, put_socket_addr_v6},
    time::{day_number, instant_parts, time_parts},
};

#[cfg(feature = "rational-as-scalar")]
use crate::data::rational::BigRational;

/// Appends `scalar`'s order-preserving encoding to `out`. When `descending`, the
/// freshly written bytes are bit-inverted so the column sorts in reverse.
pub(crate) fn encode_scalar(out: &mut Vec<u8>, scalar: &Scalar, descending: bool) {
    let start = out.len();
    encode_ascending(out, scalar);

    if descending {
        for byte in &mut out[start..] {
            *byte = !*byte;
        }
    }
}

/// The bytes that begin the encodings of the first and of the last scalars that a range finds,
/// in a column whose order is `descending` or not, where it has no other bound than `bound`.
///
/// It keeps to the scalars of one type, that of its bound, on the side that it leaves open too:
/// the order of the types tells nothing of their values. `Null`, which is of none, stands below the scalars of any
/// type, so that a range finds them all beside it. The addresses of IPv4 and those of IPv6 are of one type,
/// `IpAddr`, or `SocketAddr` with a port, which orders those of IPv4 first.
pub(crate) fn reach(bound: &Scalar, descending: bool) -> (u8, u8) {
    let (first, last) = match bound {
        Scalar::Null => (tag::NULL, u8::MAX),
        Scalar::Ipv4Addr(_) | Scalar::Ipv6Addr(_) => (tag::IPV4_ADDR, tag::IPV6_ADDR),
        Scalar::SocketAddrV4(_) | Scalar::SocketAddrV6(_) => (tag::SOCKET_ADDR_V4, tag::SOCKET_ADDR_V6),
        #[cfg(feature = "bigfloat-as-scalar")]
        Scalar::BigFloat(_) => (tag::BIG_FLOAT_NEG_INF, tag::BIG_FLOAT_NAN),
        _ => {
            // One tag begins the encoding of each scalar of any other type.
            let mut encoded = Vec::new();
            encode_ascending(&mut encoded, bound);

            (encoded[0], encoded[0])
        }
    };

    if descending { (!last, !first) } else { (first, last) }
}

fn encode_ascending(out: &mut Vec<u8>, scalar: &Scalar) {
    match scalar {
        Scalar::Null => out.push(tag::NULL),
        Scalar::Bool(v) => {
            out.push(tag::BOOL);
            out.push(u8::from(*v));
        }
        Scalar::I8(v) => signed(out, tag::I8, &v.to_be_bytes()),
        Scalar::I16(v) => signed(out, tag::I16, &v.to_be_bytes()),
        Scalar::I32(v) => signed(out, tag::I32, &v.to_be_bytes()),
        Scalar::I64(v) => signed(out, tag::I64, &v.to_be_bytes()),
        Scalar::I128(v) => signed(out, tag::I128, &v.to_be_bytes()),
        Scalar::U8(v) => {
            out.push(tag::U8);
            out.push(*v);
        }
        Scalar::U16(v) => unsigned(out, tag::U16, &v.to_be_bytes()),
        Scalar::U32(v) => unsigned(out, tag::U32, &v.to_be_bytes()),
        Scalar::U64(v) => unsigned(out, tag::U64, &v.to_be_bytes()),
        Scalar::U128(v) => unsigned(out, tag::U128, &v.to_be_bytes()),
        Scalar::F32(v) => unsigned(out, tag::F32, &float32(*v).to_be_bytes()),
        Scalar::F64(v) => unsigned(out, tag::F64, &float64(*v).to_be_bytes()),
        Scalar::Str(v) => {
            out.push(tag::STR);
            ordered_bytes(out, v.as_bytes());
        }
        Scalar::Bytes(v) => {
            out.push(tag::BYTES);
            ordered_bytes(out, v);
        }
        Scalar::Uuid(v) => {
            out.push(tag::UUID);
            out.extend_from_slice(v.as_bytes());
        }
        Scalar::Date(v) => signed(out, tag::DATE, &day_number(*v).to_be_bytes()),
        Scalar::Time(v) => {
            let (seconds, nanos) = time_parts(*v);

            out.push(tag::TIME);
            out.extend_from_slice(&seconds.to_be_bytes());
            out.extend_from_slice(&nanos.to_be_bytes());
        }
        Scalar::DateTime(v) => {
            let (day, seconds, nanos) = instant_parts(*v);

            signed(out, tag::DATETIME, &day.to_be_bytes());
            out.extend_from_slice(&seconds.to_be_bytes());
            out.extend_from_slice(&nanos.to_be_bytes());
        }
        // Its total number of nanoseconds, which any duration has within 128 bits, has the order of the durations.
        Scalar::Duration(v) => signed(out, tag::DURATION, &v.as_nanos().to_be_bytes()),
        // The parts of each of the scalars below, as storage holds them, go in the order of their values.
        Scalar::StdDuration(v) => {
            out.push(tag::STD_DURATION);
            out.extend_from_slice(&v.as_secs().to_be_bytes());
            out.extend_from_slice(&v.subsec_nanos().to_be_bytes());
        }
        Scalar::SystemTime(v) => signed(out, tag::SYSTEM_TIME, &v.to_be_bytes()),
        Scalar::Ipv4Addr(v) => {
            out.push(tag::IPV4_ADDR);
            out.extend_from_slice(&v.octets());
        }
        Scalar::Ipv6Addr(v) => {
            out.push(tag::IPV6_ADDR);
            out.extend_from_slice(&v.octets());
        }
        Scalar::SocketAddrV4(v) => {
            out.push(tag::SOCKET_ADDR_V4);
            put_socket_addr_v4(out, *v);
        }
        Scalar::SocketAddrV6(v) => {
            out.push(tag::SOCKET_ADDR_V6);
            put_socket_addr_v6(out, v);
        }
        // The links to one table stand together, in the order of the keys.
        Scalar::FKey(v) => {
            out.push(tag::FKEY);
            ordered_bytes(out, v.table_id().as_bytes());
            out.extend_from_slice(v.key().as_bytes());
        }
        #[cfg(feature = "bigint-as-scalar")]
        Scalar::BigInt(v) => {
            out.push(tag::BIG_INT);
            encode_signed_int(out, v);
        }
        #[cfg(feature = "bigfloat-as-scalar")]
        Scalar::BigFloat(v) => encode_bigfloat(out, v),
        #[cfg(feature = "rational-as-scalar")]
        Scalar::Rational(v) => encode_rational(out, v),
    }
}

/// Writes `tag` then a sign-flipped big-endian integer (two's-complement order →
/// unsigned byte order: flipping the sign bit maps the minimum to all-zero).
fn signed(out: &mut Vec<u8>, tag: u8, be: &[u8]) {
    out.push(tag);
    push_signed(out, be);
}

fn push_signed(out: &mut Vec<u8>, be: &[u8]) {
    out.push(be[0] ^ 0x80);
    out.extend_from_slice(&be[1..]);
}

/// Writes `tag` then big-endian bytes verbatim (already order-preserving for
/// unsigned integers and the float total-order transform).
fn unsigned(out: &mut Vec<u8>, tag: u8, be: &[u8]) {
    out.push(tag);
    out.extend_from_slice(be);
}

/// IEEE-754 total order: negatives (sign bit set) flip every bit; non-negatives
/// flip only the sign bit. The result compares as unsigned in value order.
fn float64(v: f64) -> u64 {
    let bits = v.to_bits();
    if bits & (1 << 63) != 0 { !bits } else { bits | (1 << 63) }
}

fn float32(v: f32) -> u32 {
    let bits = v.to_bits();
    if bits & (1 << 31) != 0 { !bits } else { bits | (1 << 31) }
}

/// Order-preserving, self-delimiting byte string: each `0x00` is escaped as
/// `0x00 0xFF`, and the whole is terminated by `0x00 0x01`.
///
/// The two-byte terminator (rather than a bare `0x00`) is what makes encodings
/// **prefix-free**: after any `0x00` the next byte is `0xFF` (escaped content) or
/// `0x01` (terminator), and `0x01 < 0xFF`, so no encoding is a prefix of
/// another. That matters for descending columns — `encode_scalar` reverses a
/// column by bit-complementing it, and bit-complement only reverses order when
/// neither operand is a prefix of the other (a bare `0x00` terminator would make
/// the empty string a prefix of `"\0"`, breaking descending order).
fn ordered_bytes(out: &mut Vec<u8>, bytes: &[u8]) {
    for &byte in bytes {
        out.push(byte);
        if byte == 0x00 {
            out.push(0xFF);
        }
    }

    out.push(0x00);
    out.push(0x01);
}

/// Appends an order-preserving, self-delimiting encoding of a non-negative
/// integer given as its minimal big-endian magnitude `mag` (no leading zero
/// bytes). The byte length is written first — itself length-prefixed, so the
/// whole encoding stays self-delimiting — meaning a longer magnitude (a larger
/// value) always sorts above a shorter one, and equal-length magnitudes then
/// compare bytewise in value order. A bare big-endian concatenation would not:
/// it sorts `[0x02]` ("2") above `[0x01, 0x00]` ("256").
#[cfg(any(feature = "bigint-as-scalar", feature = "rational-as-scalar"))]
fn put_uint_be(out: &mut Vec<u8>, mag: &[u8]) {
    let len_be = (mag.len() as u64).to_be_bytes();
    let start = len_be.iter().position(|&b| b != 0).unwrap_or(len_be.len());

    out.push((len_be.len() - start) as u8);
    out.extend_from_slice(&len_be[start..]);
    out.extend_from_slice(mag);
}

/// Appends an order-preserving encoding of a signed big integer: a sign-class
/// byte (negatives < zero < positives) then the magnitude via [`put_uint_be`].
/// For negatives the magnitude bytes are bit-inverted, so a larger magnitude (a
/// smaller value) sorts lower.
#[cfg(any(feature = "bigint-as-scalar", feature = "rational-as-scalar"))]
fn encode_signed_int(out: &mut Vec<u8>, v: &BigInt) {
    match v.sign() {
        Sign::NoSign => out.push(tag::sign::ZERO),
        Sign::Plus => {
            out.push(tag::sign::POS);
            put_uint_be(out, &v.magnitude().to_bytes_be());
        }
        Sign::Minus => {
            out.push(tag::sign::NEG);

            let start = out.len();
            put_uint_be(out, &v.magnitude().to_bytes_be());
            for b in &mut out[start..] {
                *b = !*b;
            }
        }
    }
}

/// Appends the value-ordered encoding of a `BigFloat`. The class tag orders the
/// special values and the sign; a finite, non-zero number is keyed first by `d`,
/// the base-10 exponent of its leading digit (so magnitude dominates), then by
/// its significant digits. Negatives invert the body so a larger magnitude sorts
/// lower.
#[cfg(feature = "bigfloat-as-scalar")]
fn encode_bigfloat(out: &mut Vec<u8>, v: &BigFloat) {
    if v.is_nan() {
        return out.push(tag::BIG_FLOAT_NAN);
    }
    if v.is_inf_pos() {
        return out.push(tag::BIG_FLOAT_POS_INF);
    }
    if v.is_inf_neg() {
        return out.push(tag::BIG_FLOAT_NEG_INF);
    }
    if v.is_zero() {
        return out.push(tag::BIG_FLOAT_ZERO);
    }

    let n = v.get_mantissa_len();
    let mut digits = vec![0u8; n];
    v.get_mantissa_bytes(&mut digits);

    // Trailing zeros do not change the value; dropping them makes the digit
    // string canonical, so values that are equal encode identically.
    while digits.len() > 1 && *digits.last().unwrap() == 0 {
        digits.pop();
    }

    // value = (n significant digits) × 10^e with the point after the last digit,
    // so the base-10 exponent of the leading digit is (n - 1) + e. It fits i16.
    let d = (n as i32 - 1 + i32::from(v.get_exponent())) as i16;

    let mut body = Vec::new();
    push_signed(&mut body, &d.to_be_bytes());
    ordered_bytes(&mut body, &digits);

    if v.is_negative() {
        out.push(tag::BIG_FLOAT_NEG);
        for b in &body {
            out.push(!b);
        }
    } else {
        out.push(tag::BIG_FLOAT_POS);
        out.extend_from_slice(&body);
    }
}

/// Computes the canonical continued-fraction terms `[a0, a1, …]` of `numer/denom`
/// (with `denom > 0`, as a `[BigRational]` guarantees). `a0` is the floor of the
/// value; every later term is ≥ 1 and the last is ≥ 2, so the expansion — and the
/// encoding built from it — is unique per value.
#[cfg(feature = "rational-as-scalar")]
fn continued_fraction(numer: &BigInt, denom: &BigInt) -> Vec<BigInt> {
    let mut terms = Vec::new();
    let mut p = numer.clone();
    let mut q = denom.clone();

    loop {
        // Floor division: `BigInt`'s `/` truncates toward zero, and `q` is always
        // positive, so only a negative remainder needs the downward correction.
        let trunc = &p / &q;
        let rem = &p - &(&trunc * &q);
        let (a, r) = if rem.sign() == Sign::Minus {
            (trunc - BigInt::from(1), rem + &q)
        } else {
            (trunc, rem)
        };

        terms.push(a);
        if r.sign() == Sign::NoSign {
            break;
        }

        p = q;
        q = r;
    }

    terms
}

/// Appends the value-ordered encoding of a rational via its continued fraction.
/// A continued fraction increases in its even-indexed terms and decreases in its
/// odd-indexed ones, so odd-index terms are bit-inverted. A per-position marker
/// separates "another term follows" from "the expansion stops here"; the stop
/// marker's value is chosen by parity so termination sorts on the correct side of
/// a continuation at that position.
#[cfg(feature = "rational-as-scalar")]
fn encode_rational(out: &mut Vec<u8>, v: &BigRational) {
    out.push(tag::BIG_RATIONAL);

    let terms = continued_fraction(v.numer(), v.denom());
    encode_signed_int(out, &terms[0]);

    for (i, term) in terms.iter().enumerate().skip(1) {
        out.push(tag::term::CONTINUE);

        let start = out.len();
        put_uint_be(out, &term.magnitude().to_bytes_be());
        if i % 2 == 1 {
            for b in &mut out[start..] {
                *b = !*b;
            }
        }
    }

    // The stop sits at the position just past the last term; its parity decides
    // whether "stop" must sort below (odd) or above (even) a continuation.
    let stop = if terms.len().is_multiple_of(2) {
        tag::term::STOP_EVEN
    } else {
        tag::term::STOP_ODD
    };

    out.push(stop);
}

#[cfg(test)]
mod tests {
    use std::{
        cmp::Ordering,
        net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, SocketAddrV4, SocketAddrV6},
        time::Duration,
    };

    use jiff::{
        civil::{date, time},
        tz::Offset,
        SignedDuration,
        Timestamp,
    };

    use uuid::Uuid;

    use super::*;
    use crate::{data::AValue, AKey, FKey, Value};

    fn asc(scalar: &Scalar) -> Vec<u8> {
        let mut out = Vec::new();
        encode_scalar(&mut out, scalar, false);
        out
    }

    fn desc(scalar: &Scalar) -> Vec<u8> {
        let mut out = Vec::new();
        encode_scalar(&mut out, scalar, true);
        out
    }

    /// Asserts the scalars are given in strictly ascending value order, and that
    /// the encoding preserves it (ascending) and reverses it (descending).
    fn assert_ordered(sorted: &[Scalar]) {
        for pair in sorted.windows(2) {
            let (lo, hi) = (&pair[0], &pair[1]);
            assert!(asc(lo) < asc(hi), "ascending: {lo:?} should encode below {hi:?}");
            assert!(desc(lo) > desc(hi), "descending: {lo:?} should encode above {hi:?}");
        }
    }

    #[test]
    fn signed_integers_order() {
        assert_ordered(&[
            Scalar::I32(i32::MIN),
            Scalar::I32(-2),
            Scalar::I32(-1),
            Scalar::I32(0),
            Scalar::I32(1),
            Scalar::I32(i32::MAX),
        ]);
        assert_ordered(&[Scalar::I128(i128::MIN), Scalar::I128(0), Scalar::I128(i128::MAX)]);
        assert_ordered(&[Scalar::I8(i8::MIN), Scalar::I8(0), Scalar::I8(i8::MAX)]);
        assert_ordered(&[Scalar::I16(i16::MIN), Scalar::I16(0), Scalar::I16(i16::MAX)]);
    }

    #[test]
    fn unsigned_integers_order() {
        assert_ordered(&[Scalar::U64(0), Scalar::U64(1), Scalar::U64(u64::MAX)]);
        assert_ordered(&[Scalar::U8(0), Scalar::U8(128), Scalar::U8(u8::MAX)]);
        assert_ordered(&[Scalar::U16(0), Scalar::U16(1), Scalar::U16(u16::MAX)]);
        assert_ordered(&[Scalar::U32(0), Scalar::U32(1), Scalar::U32(u32::MAX)]);
        assert_ordered(&[Scalar::U128(0), Scalar::U128(1), Scalar::U128(u128::MAX)]);
    }

    #[test]
    fn booleans_order() {
        assert_ordered(&[Scalar::Bool(false), Scalar::Bool(true)]);
    }

    #[test]
    fn floats_order() {
        assert_ordered(&[
            Scalar::F64(f64::NEG_INFINITY),
            Scalar::F64(-100.5),
            Scalar::F64(-1.0),
            Scalar::F64(0.0),
            Scalar::F64(1.0),
            Scalar::F64(100.5),
            Scalar::F64(f64::INFINITY),
        ]);
        assert_ordered(&[Scalar::F32(-1.0), Scalar::F32(0.0), Scalar::F32(1.0)]);
    }

    #[test]
    fn strings_order() {
        assert_ordered(&[
            Scalar::Str(String::new()),
            Scalar::Str("a".into()),
            Scalar::Str("ab".into()),
            Scalar::Str("b".into()),
        ]);
    }

    #[test]
    fn strings_with_interior_null_byte_stay_ordered() {
        // The escape (0x00 -> 0x00 0xFF) + 0x00 terminator must keep prefixes
        // below extensions and "\0" below ordinary bytes.
        assert_ordered(&[
            Scalar::Str("a".into()),
            Scalar::Str("a\u{0}".into()),
            Scalar::Str("a\u{0}b".into()),
            Scalar::Str("ab".into()),
        ]);
    }

    #[test]
    fn bytes_order() {
        assert_ordered(&[
            Scalar::Bytes(vec![]),
            Scalar::Bytes(vec![0]),
            Scalar::Bytes(vec![0, 0]),
            Scalar::Bytes(vec![1]),
            Scalar::Bytes(vec![255]),
        ]);
    }

    #[test]
    fn uuids_order() {
        assert_ordered(&[
            Scalar::Uuid(Uuid::from_u128(0)),
            Scalar::Uuid(Uuid::from_u128(1)),
            Scalar::Uuid(Uuid::from_u128(u128::MAX)),
        ]);
    }

    #[test]
    fn links_order_by_table_then_by_key() {
        let link = |table: &str, key: u128| Scalar::FKey(FKey::recorded(table, AKey::from(key)).unwrap());

        assert_ordered(&[
            link("$table-3", u128::MAX),
            link("people", u128::MAX),
            link("user", 9),
            link("users", 0),
            link("users", 1),
            link("users", u128::MAX),
            link("users\0", 0),
            link("users2", 0),
        ]);
    }

    #[test]
    fn temporal_order() {
        assert_ordered(&[
            Scalar::Date(date(-44, 3, 15)),
            Scalar::Date(date(1, 1, 1)),
            Scalar::Date(date(1969, 12, 31)),
            Scalar::Date(date(2026, 6, 22)),
        ]);
        assert_ordered(&[
            Scalar::Time(time(0, 0, 0, 0)),
            Scalar::Time(time(12, 0, 0, 1_000_000)),
            Scalar::Time(time(23, 59, 59, 0)),
        ]);
        assert_ordered(&[
            Scalar::DateTime(Timestamp::MIN),
            Scalar::DateTime(Timestamp::constant(-1, 0)),
            Scalar::DateTime(Timestamp::constant(0, -1)),
            Scalar::DateTime(Timestamp::UNIX_EPOCH),
            Scalar::DateTime(Timestamp::constant(0, 1)),
            Scalar::DateTime(Timestamp::constant(1, 0)),
            Scalar::DateTime(Timestamp::constant(1_782_129_600, 0)),
            Scalar::DateTime(Timestamp::MAX),
        ]);
        assert_ordered(&[
            Scalar::Duration(SignedDuration::MIN),
            Scalar::Duration(SignedDuration::from_secs(-10)),
            Scalar::Duration(SignedDuration::new(-1, -1)),
            Scalar::Duration(SignedDuration::ZERO),
            Scalar::Duration(SignedDuration::from_nanos(1)),
            Scalar::Duration(SignedDuration::from_secs(10)),
            Scalar::Duration(SignedDuration::MAX),
        ]);
    }

    #[test]
    fn times_of_the_standard_library_order() {
        assert_ordered(&[
            Scalar::StdDuration(Duration::ZERO),
            Scalar::StdDuration(Duration::from_nanos(1)),
            Scalar::StdDuration(Duration::from_nanos(999_999_999)),
            Scalar::StdDuration(Duration::from_secs(1)),
            Scalar::StdDuration(Duration::from_secs(256)),
            Scalar::StdDuration(Duration::MAX),
        ]);
        assert_ordered(&[
            Scalar::SystemTime(i128::MIN),
            Scalar::SystemTime(-1_000_000_000),
            Scalar::SystemTime(-1),
            Scalar::SystemTime(0),
            Scalar::SystemTime(1),
            Scalar::SystemTime(1_782_045_015_000_000_001),
            Scalar::SystemTime(i128::MAX),
        ]);
    }

    /// The addresses that a column of `IpAddr` holds, then those that one of `SocketAddr` does, in their order.
    fn addresses() -> [Vec<Scalar>; 2] {
        let link_local = Ipv6Addr::new(0xFE80, 0, 0, 0, 0, 0, 0, 1);
        let ips = [
            IpAddr::V4(Ipv4Addr::UNSPECIFIED),
            IpAddr::V4(Ipv4Addr::new(9, 255, 255, 255)),
            IpAddr::V4(Ipv4Addr::new(10, 0, 0, 0)),
            IpAddr::V4(Ipv4Addr::BROADCAST),
            IpAddr::V6(Ipv6Addr::UNSPECIFIED),
            IpAddr::V6(Ipv6Addr::LOCALHOST),
            IpAddr::V6(link_local),
        ];
        let sockets = [
            SocketAddr::new(ips[1], u16::MAX),
            SocketAddr::new(ips[2], 0),
            SocketAddr::new(ips[2], 1),
            SocketAddr::new(ips[2], 256),
            SocketAddr::new(ips[4], u16::MAX),
            SocketAddr::V6(SocketAddrV6::new(link_local, 80, 0, 0)),
            SocketAddr::V6(SocketAddrV6::new(link_local, 80, 0, 256)),
            SocketAddr::V6(SocketAddrV6::new(link_local, 80, 1, 0)),
            SocketAddr::V6(SocketAddrV6::new(link_local, 256, 0, 0)),
        ];
        assert!(ips.is_sorted() && sockets.is_sorted());

        [
            ips.iter().map(IpAddr::to_scalar).collect(),
            sockets.iter().map(SocketAddr::to_scalar).collect(),
        ]
    }

    #[test]
    fn addresses_order_those_of_ipv4_first() {
        for addresses in addresses() {
            assert_ordered(&addresses);
        }
    }

    #[test]
    fn a_range_of_addresses_reaches_those_of_either_version_and_nothing_else() {
        let [ips, sockets] = addresses();

        for (addresses, others) in [(&ips, &sockets), (&sockets, &ips)] {
            let holds = |bound: &Scalar, other: &Scalar| {
                let (first, last) = reach(bound, false);
                let (last_down, first_down) = reach(bound, true);
                assert_eq!((!first, !last), (first_down, last_down));

                (first..=last).contains(&asc(other)[0])
            };

            for bound in addresses {
                assert!(addresses.iter().all(|other| holds(bound, other)), "{bound:?}");
                assert!(!others.iter().any(|other| holds(bound, other)), "{bound:?}");
                assert!(!holds(bound, &Scalar::Null) && holds(&Scalar::Null, bound));
            }
        }
    }

    /// The keys of the scalars of the standard library: those of an index that this release filled stay as they are.
    #[test]
    fn the_scalars_of_the_standard_library_keep_their_keys() {
        let ipv6 = Ipv6Addr::LOCALHOST;

        for (scalar, key) in [
            (
                Scalar::StdDuration(Duration::from_millis(90_500)),
                &[30, 0, 0, 0, 0, 0, 0, 0, 90, 29, 205, 101, 0][..],
            ),
            (
                Scalar::SystemTime(1_782_045_015_000_000_001),
                &[31, 128, 0, 0, 0, 0, 0, 0, 0, 24, 187, 24, 127, 220, 212, 166, 1],
            ),
            (
                Scalar::SystemTime(-1),
                &[
                    31, 127, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255,
                ],
            ),
            (Scalar::Ipv4Addr(Ipv4Addr::LOCALHOST), &[32, 127, 0, 0, 1]),
            (
                Scalar::Ipv6Addr(ipv6),
                &[33, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1],
            ),
            (
                Scalar::SocketAddrV4(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 8080)),
                &[34, 127, 0, 0, 1, 31, 144],
            ),
            (
                Scalar::SocketAddrV6(Box::new(SocketAddrV6::new(ipv6, 8080, 7, 3))),
                &[
                    35, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1, 31, 144, 0, 0, 0, 7, 0, 0, 0, 3,
                ],
            ),
        ] {
            assert_eq!(asc(&scalar), key, "{scalar:?}");
        }
    }

    /// The keys that ArborDb 1.0 wrote, which took its dates and its times from `chrono`:
    /// an index that it filled is read, and kept up to date, through the keys written here.
    #[test]
    fn dates_and_times_keep_the_keys_of_arbordb_1_0() {
        for (scalar, key) in [
            (Scalar::Date(date(2026, 6, 21)), &[17, 128, 11, 73, 204][..]),
            (Scalar::Date(date(-44, 3, 15)), &[17, 127, 255, 192, 22]),
            (
                Scalar::Time(time(23, 59, 59, 250_000_000)),
                &[18, 0, 1, 81, 127, 14, 230, 178, 128],
            ),
            (
                Scalar::DateTime(Timestamp::constant(1_782_045_015, 1)),
                &[19, 128, 11, 73, 204, 0, 0, 175, 215, 0, 0, 0, 1],
            ),
            (
                Scalar::DateTime(Timestamp::constant(0, -750_000_000)),
                &[19, 128, 10, 249, 58, 0, 1, 81, 127, 14, 230, 178, 128],
            ),
            (
                Scalar::Duration(SignedDuration::from_millis(-90_500)),
                &[
                    20, 127, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 234, 237, 199, 151, 0,
                ],
            ),
            // More nanoseconds than an `i64` holds.
            (
                Scalar::Duration(SignedDuration::from_hours(3_000_000)),
                &[20, 128, 0, 0, 0, 0, 0, 0, 0, 149, 225, 78, 199, 118, 56, 0, 0],
            ),
        ] {
            assert_eq!(asc(&scalar), key, "{scalar:?}");
        }
    }

    #[test]
    fn null_sorts_before_every_other_type() {
        let null = asc(&Scalar::Null);
        for other in [
            Scalar::Bool(false),
            Scalar::I32(i32::MIN),
            Scalar::U8(0),
            Scalar::F64(f64::NEG_INFINITY),
            Scalar::Str(String::new()),
            Scalar::Bytes(vec![]),
        ] {
            assert!(null < asc(&other), "Null should sort before {other:?}");
        }
    }

    /// A generator of numbers, a splitmix64: it draws the same ones each time.
    struct Draw(u64);

    impl Draw {
        /// Any number, one half of them small ones.
        fn number(&mut self) -> u128 {
            let drawn = u128::from(self.half()) << 64 | u128::from(self.half());

            if self.half().is_multiple_of(2) {
                drawn % 8
            } else {
                drawn >> (self.half() % 128)
            }
        }

        /// Any number of 64 bits.
        fn half(&mut self) -> u64 {
            self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);

            let mut drawn = self.0;
            drawn = (drawn ^ (drawn >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
            drawn = (drawn ^ (drawn >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);

            drawn ^ (drawn >> 31)
        }
    }

    /// Asserts that the scalars that `scalar` makes of values, each drawn by `draw`, encode in the order that `compare`
    /// gives these values, and in the reverse one in a descending column.
    fn assert_order_kept<T>(
        mut draw: impl FnMut(&mut Draw) -> T,
        scalar: impl Fn(&T) -> Scalar,
        compare: impl Fn(&T, &T) -> Ordering,
    ) {
        let mut source = Draw(11);
        let drawn = (0..200)
            .map(|_| {
                let value = draw(&mut source);
                let scalar = scalar(&value);

                (value, asc(&scalar), desc(&scalar), scalar)
            })
            .collect::<Vec<_>>();

        for (a, a_up, a_down, a_scalar) in &drawn {
            for (b, b_up, b_down, b_scalar) in &drawn {
                let order = compare(a, b);

                assert_eq!(a_up.cmp(b_up), order, "{a_scalar:?} beside {b_scalar:?}");
                assert_eq!(b_down.cmp(a_down), order, "{a_scalar:?} beside {b_scalar:?}");
            }
        }
    }

    #[test]
    fn scalars_drawn_at_random_encode_in_the_order_of_their_values() {
        assert_order_kept(|draw| draw.number() as i8, |&n| Scalar::I8(n), Ord::cmp);
        assert_order_kept(|draw| draw.number() as i16, |&n| Scalar::I16(n), Ord::cmp);
        assert_order_kept(|draw| draw.number() as i32, |&n| Scalar::I32(n), Ord::cmp);
        assert_order_kept(|draw| draw.number() as i64, |&n| Scalar::I64(n), Ord::cmp);
        assert_order_kept(|draw| draw.number() as i128, |&n| Scalar::I128(n), Ord::cmp);
        assert_order_kept(|draw| draw.number() as u8, |&n| Scalar::U8(n), Ord::cmp);
        assert_order_kept(|draw| draw.number() as u16, |&n| Scalar::U16(n), Ord::cmp);
        assert_order_kept(|draw| draw.number() as u32, |&n| Scalar::U32(n), Ord::cmp);
        assert_order_kept(|draw| draw.number() as u64, |&n| Scalar::U64(n), Ord::cmp);
        assert_order_kept(|draw| draw.number(), |&n| Scalar::U128(n), Ord::cmp);

        // Any bits make a number, or one that is none, which stands past the infinity of its sign.
        assert_order_kept(
            |draw| f32::from_bits(draw.half() as u32),
            |&n| Scalar::F32(n),
            f32::total_cmp,
        );
        assert_order_kept(|draw| f64::from_bits(draw.half()), |&n| Scalar::F64(n), f64::total_cmp);

        let mut bytes = |draw: &mut Draw| {
            let len = draw.half() % 4;

            (0..len)
                .map(|_| [0x00, 0x01, b'a', 0x7F][draw.half() as usize % 4])
                .collect::<Vec<_>>()
        };
        assert_order_kept(&mut bytes, |v| Scalar::Bytes(v.clone()), Ord::cmp);
        assert_order_kept(
            |draw| String::from_utf8(bytes(draw)).unwrap(),
            |v| Scalar::Str(v.clone()),
            Ord::cmp,
        );
        assert_order_kept(|draw| Uuid::from_u128(draw.number()), |&v| Scalar::Uuid(v), Ord::cmp);

        // The order of an index is that of the links themselves.
        assert_order_kept(
            |draw| {
                let table = format!("t{}", String::from_utf8(bytes(draw)).unwrap());

                FKey::<Value>::recorded(&table, AKey::from(draw.number())).unwrap()
            },
            |v| Scalar::FKey(v.clone()),
            Ord::cmp,
        );
    }

    #[test]
    fn scalars_of_the_standard_library_drawn_at_random_encode_in_their_order() {
        assert_order_kept(
            |draw| Duration::new(draw.number() as u64, (draw.number() % 1_000_000_000) as u32),
            |&v| Scalar::StdDuration(v),
            Ord::cmp,
        );
        assert_order_kept(|draw| draw.number() as i128, |&v| Scalar::SystemTime(v), Ord::cmp);

        let ip = |draw: &mut Draw| {
            if draw.half().is_multiple_of(2) {
                IpAddr::V4(Ipv4Addr::from(draw.number() as u32))
            } else {
                IpAddr::V6(Ipv6Addr::from(draw.number()))
            }
        };
        assert_order_kept(ip, IpAddr::to_scalar, Ord::cmp);
        assert_order_kept(
            |draw| {
                let mut addr = SocketAddr::new(ip(draw), draw.number() as u16);
                if let SocketAddr::V6(addr) = &mut addr {
                    addr.set_flowinfo(draw.number() as u32);
                    addr.set_scope_id(draw.number() as u32);
                }

                addr
            },
            SocketAddr::to_scalar,
            Ord::cmp,
        );
    }

    #[test]
    fn dates_and_times_drawn_at_random_encode_in_their_order() {
        // An instant at most 2 000 years away from the epoch, whose nanoseconds have the sign of its seconds.
        let instant = |draw: &mut Draw| {
            let seconds = draw.number() as i64 % 63_000_000_000;
            let nanos = (draw.number() % 1_000_000_000) as i32;

            Timestamp::new(seconds, if seconds < 0 { -nanos } else { nanos }).unwrap()
        };

        assert_order_kept(instant, |&v| Scalar::DateTime(v), Ord::cmp);
        assert_order_kept(
            |draw| Offset::UTC.to_datetime(instant(draw)).date(),
            |&v| Scalar::Date(v),
            Ord::cmp,
        );
        assert_order_kept(
            |draw| Offset::UTC.to_datetime(instant(draw)).time(),
            |&v| Scalar::Time(v),
            Ord::cmp,
        );
        assert_order_kept(
            |draw| SignedDuration::from_nanos_i128(draw.number() as i128 >> 40),
            |&v| Scalar::Duration(v),
            Ord::cmp,
        );
    }

    #[cfg(feature = "bignum-as-scalar")]
    #[test]
    fn big_numbers_drawn_at_random_encode_in_the_order_of_their_values() {
        let signed = |draw: &mut Draw| {
            let number = BigInt::from(draw.number()) << (draw.half() % 3 * 100);

            if draw.half().is_multiple_of(2) { number } else { -number }
        };

        assert_order_kept(signed, |v| Scalar::BigInt(v.clone()), Ord::cmp);
        assert_order_kept(
            |draw| BigRational::new(signed(draw), BigInt::from(draw.number()) + 1),
            |v| Scalar::Rational(v.clone()),
            Ord::cmp,
        );
        assert_order_kept(
            |draw| {
                let sign = if draw.half().is_multiple_of(2) { "" } else { "-" };
                let (digits, exponent) = (draw.number(), draw.half() as i64 % 100);

                BigFloat::parse(&format!("{sign}{digits}e{exponent}")).unwrap()
            },
            |&v| Scalar::BigFloat(v),
            |a, b| a.partial_cmp(b).unwrap(),
        );
    }

    #[test]
    fn composite_keys_compare_column_by_column() {
        // Build a 2-column key (string, i32) by concatenating per-column encodings.
        fn composite(name: &str, n: i32) -> Vec<u8> {
            let mut out = Vec::new();
            encode_scalar(&mut out, &Scalar::Str(name.into()), false);
            encode_scalar(&mut out, &Scalar::I32(n), false);
            out
        }

        // The first column dominates; the second breaks ties — even when the
        // second would order the other way on its own.
        assert!(composite("a", 100) < composite("ab", 1));
        assert!(composite("a", 1) < composite("a", 2));
        assert!(composite("a", 2) < composite("b", 1));
    }

    #[cfg(feature = "bigint-as-scalar")]
    #[test]
    fn bigints_order() {
        // The 127/128 and 255/256 pairs cross a byte-length boundary — exactly
        // where a fixed-width sign flip (the previous encoding) inverted the order.
        let huge = BigInt::parse_bytes(b"123456789012345678901234567890", 10).unwrap();

        assert_ordered(&[
            Scalar::BigInt(-huge.clone()),
            Scalar::BigInt(BigInt::from(-257)),
            Scalar::BigInt(BigInt::from(-256)),
            Scalar::BigInt(BigInt::from(-129)),
            Scalar::BigInt(BigInt::from(-128)),
            Scalar::BigInt(BigInt::from(-1)),
            Scalar::BigInt(BigInt::from(0)),
            Scalar::BigInt(BigInt::from(1)),
            Scalar::BigInt(BigInt::from(127)),
            Scalar::BigInt(BigInt::from(128)),
            Scalar::BigInt(BigInt::from(255)),
            Scalar::BigInt(BigInt::from(256)),
            Scalar::BigInt(huge),
        ]);
    }

    #[cfg(feature = "bigfloat-as-scalar")]
    #[test]
    fn bigfloats_order() {
        use num_bigfloat::{INF_NEG, INF_POS};

        let bf = |s: &str| BigFloat::parse(s).unwrap();

        assert_ordered(&[
            Scalar::BigFloat(INF_NEG),
            Scalar::BigFloat(bf("-1000")),
            Scalar::BigFloat(bf("-100.5")),
            Scalar::BigFloat(bf("-1")),
            Scalar::BigFloat(bf("-0.01")),
            Scalar::BigFloat(bf("-0.001")),
            Scalar::BigFloat(bf("0")),
            Scalar::BigFloat(bf("0.001")),
            Scalar::BigFloat(bf("0.01")),
            Scalar::BigFloat(bf("0.1")),
            Scalar::BigFloat(bf("1")),
            Scalar::BigFloat(bf("1.5")),
            Scalar::BigFloat(bf("2")),
            Scalar::BigFloat(bf("10")),
            Scalar::BigFloat(bf("100.5")),
            Scalar::BigFloat(bf("1000")),
            Scalar::BigFloat(INF_POS),
        ]);

        // NaN is parked out of the value order under its own class tag.
        assert_eq!(asc(&Scalar::BigFloat(num_bigfloat::NAN)), vec![tag::BIG_FLOAT_NAN]);
    }

    #[cfg(feature = "rational-as-scalar")]
    #[test]
    fn rationals_order() {
        let r = |n: i64, d: i64| Scalar::Rational(BigRational::new(BigInt::from(n), BigInt::from(d)));

        // Spans negatives, the dense (0, 1) interval where continued fractions
        // earn their keep (1/100 < 1/3 < 1/2 < 2/3), and integers.
        assert_ordered(&[
            r(-2, 1),
            r(-3, 2),
            r(-1, 1),
            r(-1, 2),
            r(-1, 3),
            r(0, 1),
            r(1, 100),
            r(1, 3),
            r(1, 2),
            r(2, 3),
            r(1, 1),
            r(3, 2),
            r(2, 1),
            r(100, 1),
        ]);
    }
}
