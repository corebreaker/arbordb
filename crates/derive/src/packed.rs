//! [`is_packed`]: whether a struct is packed, so that a reference may not take each of its fields.

use syn::{punctuated::Punctuated, Attribute, Meta, Token};

/// Whether `attrs`, those of a struct, pack its fields: `#[repr(packed)]`, or `packed(N)`, alone or among others.
/// The fields then stand at addresses that their types may not be aligned to, and a reference to one so placed
/// fails to compile: the derive reads each through a copy instead (`data::a_data_impl`).
pub(crate) fn is_packed(attrs: &[Attribute]) -> bool {
    attrs
        .iter()
        .filter(|attr| attr.path().is_ident("repr"))
        .filter_map(|attr| {
            attr.parse_args_with(Punctuated::<Meta, Token![,]>::parse_terminated)
                .ok()
        })
        .flatten()
        .any(|hint| hint.path().is_ident("packed"))
}

#[cfg(test)]
mod tests {
    use syn::parse_quote;

    use super::*;

    #[test]
    fn a_struct_is_packed_by_any_of_the_hints_of_its_repr() {
        for attr in [
            parse_quote!(#[repr(packed)]),
            parse_quote!(#[repr(packed(2))]),
            parse_quote!(#[repr(C, packed)]),
            parse_quote!(#[repr(packed(4), C)]),
        ] {
            assert!(is_packed(&[parse_quote!(#[allow(dead_code)]), attr]));
        }

        for attr in [
            parse_quote!(#[repr(C)]),
            parse_quote!(#[repr(C, align(8))]),
            parse_quote!(#[repr(transparent)]),
            parse_quote!(#[doc = "packed"]),
            parse_quote!(#[packed]),
        ] {
            assert!(!is_packed(&[attr]));
        }
    }
}
