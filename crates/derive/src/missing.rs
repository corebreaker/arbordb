//! What the `load` of a type does where the vnode that it should load from is missing, or of another kind,
//! and none of its parts tells so: the fields of a struct or of a struct variant, the elements of a tuple variant.
//!
//! A part that must be there has the `load` fail where a vnode of another kind stands in place of the container
//! that should hold it. Where none must, nothing would tell of that vnode, and the value would load by default:
//! the `load` then looks at its vnode first (`arbordb::data::container_or_nothing`).
//!
//! Where nothing stands, a type may lead back to itself, one step further down each time, and never end:
//! nothing is read there that would stop it. It does so through a type that holds it behind a pointer,
//! whose `load` the derive does not see: one written by hand, or one stored as another one.
//! An untagged enum chooses among its variants, so it does not try there one that holds such a type.
//! A struct has no such choice: its `load` fails below the depth that a value reaches (`arbordb::data::within_reach`).
//!
//! The attributes of a part tell that it needs no vnode, where it is never loaded, or has a `default`.
//! Else its type tells the rest by its constants, since the derive sees no more of it than its name:
//! `AData::MAY_BE_MISSING`, and `AData::MAY_NOT_END`. Those of the type that the derive expands take them in turn,
//! and so does `AData::MAY_BE_MISSING_OR_DELEGATED`, which looks into no type stored as another one (`convert`).

use crate::{
    attr::FieldAttrs,
    field_code::{any, data},
};

use proc_macro2::TokenStream;
use quote::quote;
use syn::Type;

/// One part of a container, a field of an object or an element of a list: its type, and its attributes.
pub(crate) type Part<'p> = (&'p Type, &'p FieldAttrs);

/// The constants by which the impl of a type tells what its `load` does where nothing stands.
/// `may_be_missing` gives whether it may load a value there, an expression of type `bool`,
/// from the constant to read of the types of its parts: `MAY_BE_MISSING`, or `MAY_BE_MISSING_OR_DELEGATED`.
/// `may_not_end` is whether it may never end there, if it may.
pub(crate) fn constants(
    may_be_missing: impl Fn(&TokenStream) -> TokenStream,
    may_not_end: Option<&TokenStream>,
) -> TokenStream {
    let or_delegated = may_be_missing(&quote! { MAY_BE_MISSING_OR_DELEGATED });
    let may_be_missing = may_be_missing(&quote! { MAY_BE_MISSING });
    let never = quote! { false };
    let may_not_end = may_not_end.unwrap_or(&never);

    quote! {
        const MAY_BE_MISSING: ::core::primitive::bool = #may_be_missing;
        const MAY_BE_MISSING_OR_DELEGATED: ::core::primitive::bool = #or_delegated;
        const MAY_NOT_END: ::core::primitive::bool = #may_not_end;
    }
}

/// Whether each of `parts`, all those of one container, may be missing: an expression of type `bool`,
/// which reads `constant` of their types.
pub(crate) fn may_all_be_missing<'p>(parts: impl IntoIterator<Item = Part<'p>>, constant: &TokenStream) -> TokenStream {
    let constants: Vec<TokenStream> = parts
        .into_iter()
        .filter(|(_, attrs)| told_by_its_type(attrs))
        .map(|(ty, _)| {
            let data = data(ty);

            quote! { #data::#constant }
        })
        .collect();

    if constants.is_empty() {
        return quote! { true };
    }

    quote! { #(#constants)&&* }
}

/// Whether an untagged enum may load a value where nothing stands, by one of `parts`, the elements of its newtype
/// variants: an expression of type `bool`, which reads `constant` of their types.
/// It tries there each of those that it loads, but for one whose `load` may not end ([`may_not_end`]).
pub(crate) fn may_one_be_missing<'p>(parts: impl IntoIterator<Item = Part<'p>>, constant: &TokenStream) -> TokenStream {
    let parts: Vec<Part> = parts.into_iter().filter(|(_, attrs)| attrs.loads_from_node()).collect();

    if parts.iter().any(|(_, attrs)| attrs.field_default().is_some()) {
        return quote! { true };
    }

    let tried = parts
        .into_iter()
        .filter(|(_, attrs)| told_by_its_type(attrs))
        .map(|(ty, _)| {
            let data = data(ty);

            quote! { #data::#constant && !#data::MAY_NOT_END }
        })
        .collect::<Vec<TokenStream>>();

    if tried.is_empty() {
        return quote! { false };
    }

    quote! { #(#tried)||* }
}

/// Whether the `load` of one of `parts` at least may not end where nothing stands: an expression of type `bool`,
/// or `None` where none is loaded there, but for its `default`.
/// A function of the user's own (`load_with`, `with`) may lead anywhere, as a type written by hand may.
pub(crate) fn may_not_end<'p>(parts: impl IntoIterator<Item = Part<'p>>) -> Option<TokenStream> {
    let loaded: Vec<Part> = parts
        .into_iter()
        .filter(|(_, attrs)| attrs.loads_from_node() && attrs.field_default().is_none())
        .collect();

    if loaded.iter().any(|(_, attrs)| attrs.load_fn().is_some()) {
        return Some(quote! { true });
    }

    any(loaded.into_iter().map(|(ty, _)| ty), &quote! { MAY_NOT_END })
}

/// Whether the type of a part tells whether it may be missing, rather than its attributes, `attrs`:
/// one that is never loaded needs no vnode, nor does one with a `default`,
/// and one that a function of the user's own loads (`load_with`, `with`) may need none, which the derive does not see.
fn told_by_its_type(attrs: &FieldAttrs) -> bool {
    attrs.loads_from_node() && attrs.field_default().is_none() && attrs.load_fn().is_none()
}

/// The statement that has a `load` fail where a vnode of another kind than `kind`, a variant of `NodeKind`,
/// stands at `at`, a `&VPath`, in place of the container of the parts that it then loads.
/// It looks only where `may_all_be_missing`, an expression of type `bool`, tells that none of them would tell.
pub(crate) fn container_checked(may_all_be_missing: &TokenStream, kind: &TokenStream, at: &TokenStream) -> TokenStream {
    quote! {
        if #may_all_be_missing {
            ::arbordb::data::container_or_nothing(__reader, #at, ::arbordb::NodeKind::#kind)?;
        }
    }
}
