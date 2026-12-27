//! Order-preserving encoding of scalar values for index keys.
//!
//! A `Scalar` is encoded so that the bytewise (`memcmp`) order of two encodings
//! matches the values' semantic order — the property index keys rely on, since
//! the engine compares index keys bytewise. Each encoding is a 1-byte type tag
//! followed by an order-preserving, self-delimiting body, so per-column
//! encodings concatenate into a composite key and still compare correctly. A
//! descending column is the bitwise complement of its ascending encoding.
//!
//! The encoding loses nothing: a [`KeyReader`] reads back the scalars that a key holds,
//! each equal to the one that was encoded, so that a query tells the values of the columns of an entity
//! from its row alone.

mod decode;
mod encode;
mod tag;

pub(crate) use self::{
    decode::KeyReader,
    encode::{encode_scalar, reach},
};
