//! The paths inside a value that the code of the derive goes through, as expressions that build them.

use proc_macro2::TokenStream;
use quote::{quote, ToTokens};

/// The path of the child `name` of the vnode at `parent`, an expression of type `&VPath`: one of type `VPath`.
pub(crate) fn child_name(parent: &TokenStream, name: impl ToTokens) -> TokenStream {
    quote! { ::arbordb::path::VPath::child_name(#parent, #name) }
}

/// The path of the element `index` of the list at `parent`, an expression of type `&VPath`: one of type `VPath`.
pub(crate) fn child_index(parent: &TokenStream, index: u64) -> TokenStream {
    quote! { ::arbordb::path::VPath::child_index(#parent, #index) }
}

/// The path of the child `name` of the root of a value, an expression of type `VPath`.
pub(crate) fn child_of_root(name: impl ToTokens) -> TokenStream {
    child_name(&quote! { &::arbordb::path::VPath::root() }, name)
}
