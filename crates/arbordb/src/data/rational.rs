//! [`BigRational`], the arbitrary-precision rational, and the reading of a stored one.

use crate::{
    codec::Reader,
    error::{AdbError, AdbResult},
};

use num_bigint::{BigInt, Sign};
use num_rational::Ratio;

pub type BigRational = Ratio<BigInt>;

/// Decodes a rational from its numerator then its denominator, each a length-prefixed signed big-endian integer.
/// One over zero, of which `Ratio` makes no value, is [`Corrupt`](AdbError::Corrupt).
pub(crate) fn decode_rational(r: &mut Reader<'_>) -> AdbResult<BigRational> {
    let numer = BigInt::from_signed_bytes_be(r.bytes()?);
    let denom = BigInt::from_signed_bytes_be(r.bytes()?);

    if denom.sign() == Sign::NoSign {
        return Err(AdbError::Corrupt("a rational over zero".into()));
    }

    Ok(BigRational::new(numer, denom))
}
