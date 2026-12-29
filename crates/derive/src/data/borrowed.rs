//! The value of a field of the struct, as the code that stores it borrows it.

use proc_macro2::TokenStream;
use quote::quote_spanned;

use crate::{derived_name::derived, fields::Field};

/// The expression that borrows the value of `field` from the struct.
/// A `packed` struct may hold a field at an address that no reference takes: it is copied out first,
/// as the derives of the standard library do, and Serde's, which refuses a field whose type is not `Copy`.
///
/// The whole expression stands at the field in the definition, and so does the name of the field in it
/// (`derived`, where an expression at the place of the derive has `used`):
/// the error about a field that cannot be copied out points at the field.
pub(super) fn borrowed(field: &Field, packed: bool) -> TokenStream {
    let ident = derived(field.ident());

    if packed {
        return quote_spanned! { ident.span() => &{ self.#ident } };
    }

    quote_spanned! { ident.span() => &self.#ident }
}
