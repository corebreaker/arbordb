//! Scalar leaf rendering shared by the JSON and YAML writers — the single place
//! that fixes each scalar's textual form, and the only lossy step of an export.
//!
//! Numbers and booleans are emitted verbatim; `null` covers null and the
//! non-finite floats (which neither format can spell as a number); everything
//! else is double-quoted — dates and times as ISO 8601 / RFC 3339, a UUID
//! hyphenated, raw bytes as Base64, a duration as its (possibly fractional)
//! seconds count, a link as `fkey:<table>:<UUID>`, a rational as `num/den`.

use std::fmt::{Display, Write};

use super::{base64, string::quote};
use crate::{
    data::Scalar,
    time::{instant_text, seconds_text, time_text},
};

/// Appends `scalar`'s rendering to `out`.
pub(super) fn write_scalar(out: &mut String, scalar: &Scalar) {
    match scalar {
        Scalar::Null => out.push_str("null"),
        Scalar::Bool(true) => out.push_str("true"),
        Scalar::Bool(false) => out.push_str("false"),

        Scalar::I8(v) => number(out, v),
        Scalar::I16(v) => number(out, v),
        Scalar::I32(v) => number(out, v),
        Scalar::I64(v) => number(out, v),
        Scalar::I128(v) => number(out, v),
        Scalar::U8(v) => number(out, v),
        Scalar::U16(v) => number(out, v),
        Scalar::U32(v) => number(out, v),
        Scalar::U64(v) => number(out, v),
        Scalar::U128(v) => number(out, v),

        // The non-finite floats have no JSON/YAML number spelling.
        Scalar::F32(v) if v.is_finite() => number(out, v),
        Scalar::F32(_) => out.push_str("null"),
        Scalar::F64(v) if v.is_finite() => number(out, v),
        Scalar::F64(_) => out.push_str("null"),

        Scalar::Str(v) => quote(out, v),
        Scalar::Bytes(v) => quote(out, &base64::encode(v)),
        Scalar::Uuid(v) => quote(out, &v.to_string()),

        Scalar::Date(v) => quote(out, &v.to_string()),
        Scalar::Time(v) => quote(out, &time_text(*v)),
        Scalar::DateTime(v) => quote(out, &instant_text(*v)),
        Scalar::Duration(v) => out.push_str(&seconds_text(*v)),
        Scalar::FKey(v) => quote(out, &v.to_string()),

        #[cfg(feature = "bigint-as-scalar")]
        Scalar::BigInt(v) => number(out, v),

        #[cfg(feature = "bigfloat-as-scalar")]
        Scalar::BigFloat(v) => write_big_float(out, v),

        #[cfg(feature = "rational-as-scalar")]
        Scalar::Rational(v) => quote(out, &format!("{}/{}", v.numer(), v.denom())),
    }
}

/// Appends a value's `Display` form, without an intermediate `String`.
fn number(out: &mut String, value: impl Display) {
    let _ = write!(out, "{value}");
}

/// A finite big float renders as its decimal literal; the special values (NaN,
/// ±∞), which num-bigfloat carries as `BigFloat`, share the float fallback to
/// `null`.
#[cfg(feature = "bigfloat-as-scalar")]
fn write_big_float(out: &mut String, v: &num_bigfloat::BigFloat) {
    if v.is_nan() || v.is_inf_pos() || v.is_inf_neg() {
        out.push_str("null");
    } else {
        number(out, v);
    }
}

#[cfg(test)]
mod tests {
    use jiff::{
        civil::{date, time},
        SignedDuration,
        Timestamp,
    };

    use uuid::Uuid;

    use super::*;

    fn render(scalar: Scalar) -> String {
        let mut out = String::new();
        write_scalar(&mut out, &scalar);

        out
    }

    #[test]
    fn numbers_are_verbatim() {
        assert_eq!(render(Scalar::Bool(true)), "true");
        assert_eq!(render(Scalar::Bool(false)), "false");
        assert_eq!(render(Scalar::I8(-8)), "-8");
        assert_eq!(render(Scalar::I16(-16)), "-16");
        assert_eq!(render(Scalar::I32(-32)), "-32");
        assert_eq!(render(Scalar::I64(-64)), "-64");
        assert_eq!(render(Scalar::I128(i128::MIN)), i128::MIN.to_string());
        assert_eq!(render(Scalar::U8(7)), "7");
        assert_eq!(render(Scalar::U16(16)), "16");
        assert_eq!(render(Scalar::U32(32)), "32");
        assert_eq!(render(Scalar::U64(64)), "64");
        assert_eq!(render(Scalar::U128(u128::MAX)), u128::MAX.to_string());
        assert_eq!(render(Scalar::F32(1.5)), "1.5");
        assert_eq!(render(Scalar::F64(1.5)), "1.5");
    }

    #[cfg(feature = "bigfloat-as-scalar")]
    #[test]
    fn big_float_renders_as_a_literal_or_null() {
        use num_bigfloat::{BigFloat, INF_POS, NAN};

        // A finite value renders as its (fixed-precision) decimal literal, not `null`.
        let finite = render(Scalar::BigFloat(BigFloat::from_f64(1.5)));
        assert!(finite.starts_with("1.5"), "got {finite}");

        // The non-finite values share the float fallback to `null`.
        assert_eq!(render(Scalar::BigFloat(NAN)), "null");
        assert_eq!(render(Scalar::BigFloat(INF_POS)), "null");
    }

    #[test]
    fn non_finite_floats_are_null() {
        assert_eq!(render(Scalar::F64(f64::NAN)), "null");
        assert_eq!(render(Scalar::F64(f64::INFINITY)), "null");
        assert_eq!(render(Scalar::F32(f32::NEG_INFINITY)), "null");
    }

    #[test]
    fn strings_and_bytes_are_quoted() {
        assert_eq!(render(Scalar::Str("a\"b".into())), "\"a\\\"b\"");
        assert_eq!(render(Scalar::Bytes(vec![0, 1, 2, 255])), "\"AAEC/w==\"");
    }

    #[test]
    fn uuid_is_quoted_and_hyphenated() {
        assert_eq!(
            render(Scalar::Uuid(Uuid::from_u128(0))),
            "\"00000000-0000-0000-0000-000000000000\""
        );
    }

    #[test]
    fn a_link_is_the_quoted_text_that_it_prints() {
        let link = "fkey:the \"users\":00000000-0000-0000-0000-000000000007";

        assert_eq!(
            render(Scalar::FKey(link.parse().unwrap())),
            r#""fkey:the \"users\":00000000-0000-0000-0000-000000000007""#
        );
    }

    #[test]
    fn temporal_scalars_are_iso_text() {
        assert_eq!(render(Scalar::Date(date(2026, 6, 28))), "\"2026-06-28\"");
        assert_eq!(render(Scalar::Time(time(23, 59, 9, 0))), "\"23:59:09\"");
        assert_eq!(render(Scalar::Time(time(23, 59, 9, 500_000_000))), "\"23:59:09.500\"");

        let noon = Timestamp::constant(1_782_648_000, 0);
        assert_eq!(render(Scalar::DateTime(noon)), "\"2026-06-28T12:00:00+00:00\"");
    }

    #[test]
    fn duration_is_decimal_seconds() {
        assert_eq!(render(Scalar::Duration(SignedDuration::from_secs(90))), "90");
        assert_eq!(render(Scalar::Duration(SignedDuration::from_millis(1500))), "1.5");
        assert_eq!(render(Scalar::Duration(SignedDuration::from_millis(-500))), "-0.5");
        assert_eq!(render(Scalar::Duration(SignedDuration::from_millis(-90_500))), "-90.5");
    }

    #[cfg(feature = "bigint-as-scalar")]
    #[test]
    fn big_integer_renders_verbatim() {
        assert_eq!(render(Scalar::BigInt(num_bigint::BigInt::from(-42))), "-42");
    }

    #[cfg(feature = "rational-as-scalar")]
    #[test]
    fn rational_renders_as_num_over_den() {
        let rational =
            crate::data::rational::BigRational::new(num_bigint::BigInt::from(1), num_bigint::BigInt::from(3));

        assert_eq!(render(Scalar::Rational(rational)), "\"1/3\"");
    }
}
