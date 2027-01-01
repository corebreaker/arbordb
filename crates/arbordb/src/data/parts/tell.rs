//! [`Tell`] - what a struct stored as an object tells its fields to.

use crate::{access::Writer, data::AData, error::AdbResult, path::VPath};

/// What a struct stored as an object tells its fields to, one by one, in the order of their definition
/// ([`AFlatten::tell_parts`](crate::data::AFlatten)): the same code of the struct so serves to write its bytes
/// ([`Parts`](super::Parts)), to store each field through a [`Writer`] ([`store_parts`](super::store_parts)),
/// and to do either for a struct that flattens it.
///
/// No call fails: once a field could not be stored, those after it are let go, and no function of the user's own runs.
/// The error is told once they have all come.
///
/// Public only so that the code the derive generates can tell the fields from the user's crate;
/// it is **not** part of the stable API.
#[doc(hidden)]
pub trait Tell<'t> {
    /// The writer lent to what stores a field in place of its type.
    type Writer: Writer;

    /// Tells the field named `name`, which its type stores.
    fn value<T: AData>(&mut self, name: &'t str, value: &'t T);

    /// Tells the field named `name`, which `store` writes at the path that it is given.
    fn write(&mut self, name: &'t str, store: impl FnOnce(&Self::Writer, &VPath) -> AdbResult<()>);

    /// Tells the fields of a flattened type written by hand, which `store` writes into the object,
    /// at the path that it is given.
    fn merge(&mut self, store: impl FnOnce(&Self::Writer, &VPath) -> AdbResult<()>);
}
