//! [`Layout`]: what the `AData` impl of a struct does as the container of its fields has it.

use proc_macro2::TokenStream;

use super::{list, object};
use crate::fields::Field;

/// The code of the `AData` impl of a struct that depends on the container that holds its fields.
pub(super) struct Layout {
    /// The constants that tell how the struct stores its values (`stored`).
    pub(super) told:        TokenStream,
    /// The statements of `store`: they put the container at `__at`, then store each field into it.
    pub(super) store:       TokenStream,
    /// The statement of `load` that looks at the container at `__at`, before any field is loaded.
    pub(super) looked_at:   TokenStream,
    /// The initializer of each field in `load`, one after the other.
    pub(super) loads:       TokenStream,
    /// The `encode_node` of the struct, which writes the blob of each field straight, without a `Value`.
    /// None where a field emits none through `AData::encode_node`: the struct keeps the default of the trait,
    /// which goes through `store`, and is always right, but not as fast.
    pub(super) encode_node: Option<TokenStream>,
}

impl Layout {
    /// The layout of a struct whose fields are `fields`: a list if it is `positional`, or else an object.
    /// `packed` says whether each field is read through a copy (`packed::is_packed`).
    pub(super) fn of(fields: &[Field], positional: bool, packed: bool) -> Self {
        if positional {
            list::layout(fields, packed)
        } else {
            object::layout(fields, packed)
        }
    }
}
