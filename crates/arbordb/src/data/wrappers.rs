//! `Reverse<T>`, `Wrapping<T>` and `Saturating<T>` as `AData`: each is stored as what it holds,
//! and leaves no trace of itself.
//!
//! So a field may go into one of them, or out of it, with no change to the values stored before,
//! and its accessors are those of what it holds.
//! What each of them changes, the order of two values or their sum, is for the program alone:
//! an index orders a `Reverse<T>` by the `T` that it holds, in the direction of its column.
//!
//! Each holds its value in place, and no type holds itself in place:
//! it takes the constants of that value, and is [`AFlatten`] where the value is, as a `Cow` (`pointers`).

use std::{
    cmp::Reverse,
    num::{Saturating, Wrapping},
};

use super::{AData, AFlatten, FieldNames, NodeEncoder, Stored, Tell};

use crate::{
    access::{Reader, Writer},
    error::AdbResult,
    path::VPath,
};

/// Implements `AData` for types of the standard library that each hold a value of any type in their field `0`.
macro_rules! wrapper_adata {
    ($($wrapper:ident),+) => {$(
        impl<T: AData> AData for $wrapper<T> {
            type Mut<'t> = T::Mut<'t>;
            type Ref<'t> = T::Ref<'t>;

            const COMES_BACK: bool = T::COMES_BACK;
            const MAY_BE_MISSING: bool = T::MAY_BE_MISSING;
            const MAY_BE_MISSING_OR_DELEGATED: bool = T::MAY_BE_MISSING_OR_DELEGATED;
            const MAY_NOT_END: bool = T::MAY_NOT_END;
            const STORED: Stored = T::STORED;
            const STORED_OR_DELEGATED: Stored = T::STORED_OR_DELEGATED;

            fn store<W: Writer>(&self, writer: &W, at: &VPath) -> AdbResult<()> {
                self.0.store(writer, at)
            }

            fn encode_node(&self, enc: &mut NodeEncoder) -> AdbResult<u32> {
                self.0.encode_node(enc)
            }

            fn load<R: Reader>(reader: &R, at: &VPath) -> AdbResult<Self> {
                T::load(reader, at).map(Self)
            }
        }

        // As for a pointer, the error of a field that cannot be flattened lists none of them.
        #[diagnostic::do_not_recommend]
        impl<T: AFlatten> AFlatten for $wrapper<T> {
            const NAMES: &'static FieldNames = T::NAMES;

            fn tell_parts<'t, P: Tell<'t>>(&'t self, parts: &mut P) {
                self.0.tell_parts(parts);
            }
        }
    )+};
}

wrapper_adata!(Reverse, Wrapping, Saturating);
