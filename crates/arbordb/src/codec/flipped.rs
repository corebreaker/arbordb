//! What a failing disk may make of a record, for the tests of whatever reads one.

/// `bytes` with one bit flipped, for each of their bits.
pub(crate) fn flipped(bytes: &[u8]) -> impl Iterator<Item = Vec<u8>> + '_ {
    (0..bytes.len() * 8).map(|bit| {
        let mut flipped = bytes.to_vec();
        flipped[bit / 8] ^= 1 << (bit % 8);

        flipped
    })
}
