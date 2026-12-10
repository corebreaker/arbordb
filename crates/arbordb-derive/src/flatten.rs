//! Codegen for `#[arbor(flatten)]`: the types a struct's flattened fields must merge as,
//! and the struct's own `AFlatten` impl, which lets another struct flatten it in turn.

use crate::{fields::Field, generics::Generics};
use proc_macro2::TokenStream;
use quote::quote;
use syn::{Ident, Type};

/// The types of the struct's `#[arbor(flatten)]` fields, each of which its impls require to be `AFlatten`.
pub(crate) fn flattened_types<'f>(fields: &'f [Field]) -> impl Iterator<Item = &'f Type> {
    fields
        .iter()
        .filter(|field| field.attrs().is_flatten())
        .map(|field| field.ty())
}

/// Generates `impl AFlatten for Struct`: a struct stored field by field is an object,
/// whose fields merge into the object of a struct that flattens it.
/// It is bounded as the `AData` impl is, which requires `AFlatten` of the struct's own flattened fields.
pub(crate) fn flatten_impl(name: &Ident, fields: &[Field], generics: &Generics) -> TokenStream {
    let impl_generics = generics.adata_impl();
    let ty_generics = generics.adata_ty();
    let where_clause = generics.adata_where_flattening(flattened_types(fields));

    quote! {
        #[automatically_derived]
        impl #impl_generics ::arbordb::data::AFlatten for #name #ty_generics #where_clause {}
    }
}
