//! The `store` of a struct stored as an object: each field that it tells goes to its place, through a [`Writer`].

use super::Tell;
use crate::{
    access::Writer,
    data::{AData, AFlatten},
    error::AdbResult,
    path::VPath,
};

/// Stores each field told at its name, in the object at `object`.
struct Fields<'w, W> {
    /// What the fields are stored through.
    writer: &'w W,
    /// The path of the object.
    object: &'w VPath,
    /// The error of the first field that could not be stored, if any.
    stored: AdbResult<()>,
}

impl<'t, W: Writer> Tell<'t> for Fields<'_, W> {
    type Writer = W;

    #[inline]
    fn value<T: AData>(&mut self, name: &'t str, value: &'t T) {
        if self.stored.is_ok() {
            self.stored = value.store(self.writer, &self.object.child_name(name));
        }
    }

    #[inline]
    fn write(&mut self, name: &'t str, store: impl FnOnce(&W, &VPath) -> AdbResult<()>) {
        if self.stored.is_ok() {
            self.stored = store(self.writer, &self.object.child_name(name));
        }
    }

    #[inline]
    fn merge(&mut self, store: impl FnOnce(&W, &VPath) -> AdbResult<()>) {
        if self.stored.is_ok() {
            self.stored = store(self.writer, self.object);
        }
    }
}

/// Stores `value`, a struct stored as an object, at `at`: the object, then each field that it tells.
///
/// The `store` of a derived struct makes this call alone.
/// Public only so that the code the derive generates can make it from the user's crate;
/// it is **not** part of the stable API.
#[doc(hidden)]
#[inline]
pub fn store_parts<T: AFlatten, W: Writer>(value: &T, writer: &W, at: &VPath) -> AdbResult<()> {
    writer.ensure_container(at, false)?;

    let mut fields = Fields {
        writer,
        object: at,
        stored: Ok(()),
    };
    value.tell_parts(&mut fields);

    fields.stored
}
