//! Codegen for `#[arbor(flatten)]`: the types a struct's flattened fields must merge as,
//! the struct's own `AFlatten` impl, which lets another struct flatten it in turn,
//! and the checks that no two of the fields that share the struct's object are stored at one name.

use crate::{
    fields::Field,
    generics::{end_span, Generics},
};
use proc_macro2::TokenStream;
use quote::{quote, quote_spanned};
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
///
/// It declares the names at which the struct stores its fields, those of its flattened fields' types included,
/// once `checks`, the assertions of [`shadowing_checks`], have found no two of them that share a name.
/// The checks of a struct that is not generic run in a constant beside the impl, at once, `cargo check` included.
/// Those of a generic struct run in the constant of its names, which its `store` and its `load` evaluate
/// once its type parameters are known ([`names_checked`]), as does the constant of a struct that flattens it.
pub(crate) fn flatten_impl(name: &Ident, fields: &[Field], generics: &Generics, checks: &[TokenStream]) -> TokenStream {
    let impl_generics = generics.adata_impl();
    let ty_generics = generics.adata_ty();
    let where_clause = generics.adata_where_flattening(flattened_types(fields));

    let own = fields.iter().filter(|field| field.is_stored_at_name()).map(Field::name);
    let flattened = flattened_types(fields).map(names_of);

    // A constant outside the impls can name the types of the fields of a struct with no generic parameters only.
    let (checked_in_names, checked_beside) = if checks.is_empty() || generics.is_generic() {
        (checks, quote! {})
    } else {
        let beside = quote! {
            const _: () = {
                #(#checks)*
            };
        };

        (&[][..], beside)
    };

    quote! {
        #[automatically_derived]
        impl #impl_generics ::arbordb::data::AFlatten for #name #ty_generics #where_clause {
            const NAMES: &'static ::arbordb::data::FieldNames = {
                #(#checked_in_names)*

                &::arbordb::data::FieldNames::new(&[#(#own),*], &[#(#flattened),*])
            };
        }

        #checked_beside
    }
}

/// The statement that has the `store` or the `load` of a generic struct evaluate the constant of its names,
/// and so `checks`, its assertions, once its type parameters are known: a clash then fails `cargo build`,
/// but not `cargo check`, which evaluates no constant of a generic item.
/// Nothing for a struct with no check, or one that is not generic, checked beside its `AFlatten` impl.
pub(crate) fn names_checked(checks: &[TokenStream], generics: &Generics) -> TokenStream {
    if !generics.is_generic() || checks.is_empty() {
        return quote! {};
    }

    quote! {
        const {
            let _ = <Self as ::arbordb::data::AFlatten>::NAMES;
        }
    }
}

/// The names that `ty`, the type of a flattened field, declares in its `AFlatten` impl.
/// The path takes the span of the bound with which the struct's impls require `ty` to be `AFlatten`:
/// a type that is not is then reported once, as the bound reports it.
fn names_of(ty: &Type) -> TokenStream {
    quote_spanned! { end_span(ty) => <#ty as ::arbordb::data::AFlatten>::NAMES }
}

/// The assertions that refuse two fields that share the struct's object and are stored at one name:
/// one of the struct's own and one of a struct that a flattened field holds, at any depth, whichever is written first;
/// or one of each of two structs that two flattened fields hold.
/// Each is spanned to the field it refuses, the later one of two flattened fields.
/// None for a struct with no flattened field, nor for two of its own fields, which `fields::distinct_names` refuses.
/// They are built once per struct, for its `AFlatten` impl ([`flatten_impl`]) and its `store` and `load`
/// ([`names_checked`]).
pub(crate) fn shadowing_checks(fields: &[Field]) -> Vec<TokenStream> {
    let flattened: Vec<&Field> = fields.iter().filter(|field| field.attrs().is_flatten()).collect();
    let mut checks = Vec::new();

    for (position, flat) in flattened.iter().enumerate() {
        let names = names_of(flat.ty());

        for field in fields.iter().filter(|field| field.is_stored_at_name()) {
            let stored = field.name();
            let message = format!(
                "field `{}` is stored at the name \"{stored}\", as a field of the flattened field `{}` is: \
                 a value holds one vnode per name",
                field.ident(),
                flat.ident(),
            );

            checks.push(quote_spanned! { field.ident().span() =>
                ::core::assert!(!#names.holds(#stored), "{}", #message);
            });
        }

        for earlier in &flattened[..position] {
            let earlier_names = names_of(earlier.ty());
            let message = format!(
                "flattened fields `{}` and `{}` both hold a field stored at one name: a value holds one vnode per name",
                earlier.ident(),
                flat.ident(),
            );

            checks.push(quote_spanned! { flat.ident().span() =>
                ::core::assert!(!#names.meets(#earlier_names), "{}", #message);
            });
        }
    }

    checks
}
