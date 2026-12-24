//! Codegen for `#[arbor(flatten)]`: the types a struct's flattened fields must merge as,
//! the struct's own `AFlatten` impl, which lets another struct flatten it in turn,
//! and the checks that no two of the fields that share an object are stored at one name,
//! nor one loads from an alias at the name of another:
//! the object of a struct, or the payload of a struct variant of an enum, and its tag under internal tagging.

use crate::{
    fields::Field,
    generics::Generics,
    place::{as_trait, on_type},
    refusal::refused_unless,
};
use proc_macro2::TokenStream;
use quote::{format_ident, quote, quote_spanned};
use syn::{Ident, LitStr, Type};

/// The types of the `#[arbor(flatten)]` fields among `fields`, of a struct or of a struct variant of an enum,
/// each of which the type's impls require to be `AFlatten`.
pub(crate) fn flattened_types<'f>(fields: &'f [Field]) -> impl Iterator<Item = &'f Type> {
    fields
        .iter()
        .filter(|field| field.attrs().is_flatten())
        .map(|field| field.ty())
}

/// The statement that has the `store` of a flattened field require its type, `ty`, to be `AFlatten`:
/// a type that is not fails to compile, with an error pointing at it.
/// The `store` asks it, rather than the where-clause of its impl: `ty` may ask for that impl in its turn,
/// where it holds values of the type that flattens it ([`Generics::adata_where_flattening`]).
pub(crate) fn merge_checked(ty: &Type) -> TokenStream {
    let names = names_of(ty);

    quote! {
        let _ = #names;
    }
}

/// Generates `impl AFlatten for Struct`: a struct stored field by field is an object,
/// whose fields merge into the object of a struct that flattens it.
/// It is bounded as the `AData` impl is, and requires the types of the struct's own flattened fields to be `AFlatten`
/// where it takes their names.
///
/// It declares the names at which the struct stores its fields, and the aliases from which they load,
/// those of its flattened fields' types included,
/// and stands beside the constants that hold `checks`, the assertions of [`shadowing_checks`] and [`alias_checks`]
/// ([`check_constants`]).
pub(crate) fn flatten_impl(name: &Ident, fields: &[Field], generics: &Generics, checks: &[TokenStream]) -> TokenStream {
    let impl_generics = generics.adata_impl();
    let ty_generics = generics.adata_ty();
    let where_clause = generics.adata_where_flattening(flattened_types(fields));

    let mut own: Vec<&str> = fields
        .iter()
        .filter(|field| field.is_stored_at_name())
        .map(Field::name)
        .collect();
    let mut aliases: Vec<String> = fields
        .iter()
        .flat_map(|field| field.attrs().aliases())
        .map(LitStr::value)
        .collect();
    let flattened = flattened_types(fields).map(names_of);

    // `FieldNames` compares two lists of names in one pass over both, in their order.
    own.sort_unstable();
    aliases.sort_unstable();

    let checked = check_constants(name, generics, &where_clause, checks);

    quote! {
        #[automatically_derived]
        impl #impl_generics ::arbordb::data::AFlatten for #name #ty_generics #where_clause {
            const NAMES: &'static ::arbordb::data::FieldNames =
                &::arbordb::data::FieldNames::new(&[#(#own),*], &[#(#aliases),*], &[#(#flattened),*]);
        }

        #checked
    }
}

/// The constants that hold `checks`, the assertions that refuse two fields stored at one name in an object
/// that a flattened field shares, or an alias at the name of another field there,
/// of the struct or the enum `name`, each in a constant of its own,
/// so that each clash is reported, where a constant that held them all would stop at the first.
/// A type that is not generic has them in free constants, evaluated at once, `cargo check` included.
/// A constant outside the impls cannot name the types of a generic type's fields:
/// such a type has them in hidden associated constants of an impl of its own ([`check_ident`]),
/// bounded by `where_clause`, as its `AData` impl is,
/// which its `store` and its `load` evaluate once its type parameters are known ([`names_checked`]).
pub(crate) fn check_constants(
    name: &Ident,
    generics: &Generics,
    where_clause: &TokenStream,
    checks: &[TokenStream],
) -> TokenStream {
    if checks.is_empty() {
        return quote! {};
    }

    if !generics.is_generic() {
        return quote! {
            #(
                const _: () = {
                    #checks
                };
            )*
        };
    }

    let impl_generics = generics.adata_impl();
    let ty_generics = generics.adata_ty();
    let idents = (0..checks.len()).map(check_ident);

    quote! {
        #[automatically_derived]
        impl #impl_generics #name #ty_generics #where_clause {
            #(
                #[doc(hidden)]
                const #idents: () = {
                    #checks
                };
            )*
        }
    }
}

/// The statements that have the `store` or the `load` of a generic struct or enum evaluate each of `checks`,
/// its assertions, in the constant of its own that holds it ([`check_ident`]), once its type parameters are known:
/// a clash then fails `cargo build`, but not `cargo check`, which evaluates no constant of a generic item.
/// Each constant is evaluated once per instantiation, so that a clash is reported once,
/// whether the type is stored, loaded, or both.
/// Nothing for a type that is not generic, whose checks are free constants ([`check_constants`]).
pub(crate) fn names_checked(checks: &[TokenStream], generics: &Generics) -> TokenStream {
    if !generics.is_generic() {
        return quote! {};
    }

    let idents = (0..checks.len()).map(check_ident);

    quote! {
        #(
            const {
                let _ = Self::#idents;
            }
        )*
    }
}

/// The name of the hidden associated constant that holds the check at `index` in the checks of a generic type.
fn check_ident(index: usize) -> Ident {
    format_ident!("__ARBORDB_SHADOWING_CHECK_{index}")
}

/// The names that `ty`, the type of a flattened field, declares in its `AFlatten` impl,
/// a path that requires `ty` to be `AFlatten`, wherever the code of the derive holds it.
/// It takes the span of the type, so that one that is not is reported there, once for all of these places.
fn names_of(ty: &Type) -> TokenStream {
    let flatten = as_trait(ty, quote! { ::arbordb::data::AFlatten }, ty);

    quote_spanned! { on_type(ty) => #flatten::NAMES }
}

/// The assertions that refuse two fields that share an object and are stored at one name, among `fields`,
/// those of a struct or of a struct variant of an enum:
/// one of its own and one of a struct that a flattened field holds, at any depth, whichever is written first;
/// or one of each of two structs that two flattened fields hold.
/// Each is spanned to the field it refuses, the later one of two flattened fields.
/// None without a flattened field, nor for two fields of its own, which `fields::distinct_names` refuses.
/// They are built once per type, for the constants that hold them ([`check_constants`])
/// and for the `store` and `load` of a generic type, which evaluate them ([`names_checked`]).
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

            let apart = quote! { !::arbordb::data::FieldNames::holds(#names, #stored) };

            checks.push(refused_unless(&apart, field.ident().span(), &message));
        }

        for earlier in &flattened[..position] {
            let earlier_names = names_of(earlier.ty());
            let message = format!(
                "flattened fields `{}` and `{}` both hold a field stored at one name: a value holds one vnode per name",
                earlier.ident(),
                flat.ident(),
            );

            let apart = quote! { !::arbordb::data::FieldNames::meets(#names, #earlier_names) };

            checks.push(refused_unless(&apart, flat.ident().span(), &message));
        }
    }

    checks
}

/// The assertions that refuse, among `fields`, those of a struct or of a struct variant of an enum,
/// an alias from which a field loads at a name at which another field that shares its object is stored,
/// where one of the two is a field of a struct that a flattened field holds, at any depth:
/// where the field is missing, it would load the value of the other.
/// The alias is that of a field of its own, at a name that a flattened field's type holds;
/// that of a field of a flattened field's type, at the name of a field of its own, or at a name that another holds.
/// Each points at the alias of a field of its own, or at the flattened field whose type holds the alias.
/// None without a flattened field, nor for an alias of a field of its own at the name of another,
/// which `fields::aliases_apart` refuses.
/// They are built once per type, as those of [`shadowing_checks`] are, and held and evaluated with them.
pub(crate) fn alias_checks(fields: &[Field]) -> Vec<TokenStream> {
    let flattened: Vec<&Field> = fields.iter().filter(|field| field.attrs().is_flatten()).collect();
    let mut checks = Vec::new();

    for (position, flat) in flattened.iter().enumerate() {
        let names = names_of(flat.ty());

        for field in fields {
            for alias in field.attrs().aliases() {
                let message = format!(
                    "field `{}` has the alias \"{}\", at which a field of the flattened field `{}` is stored: \
                     where `{}` is missing, it would load that field's value",
                    field.ident(),
                    alias.value(),
                    flat.ident(),
                    field.ident(),
                );

                let apart = quote! { !::arbordb::data::FieldNames::holds(#names, #alias) };

                checks.push(refused_unless(&apart, alias.span(), &message));
            }
        }

        for field in fields.iter().filter(|field| field.is_stored_at_name()) {
            let stored = field.name();
            let message = format!(
                "a field of the flattened field `{}` has the alias \"{stored}\", at which field `{}` is stored: \
                 where it is missing, it would load the value of `{}`",
                flat.ident(),
                field.ident(),
                field.ident(),
            );

            let apart = quote! { !::arbordb::data::FieldNames::has_alias(#names, #stored) };

            checks.push(refused_unless(&apart, flat.ident().span(), &message));
        }

        for earlier in &flattened[..position] {
            checks.push(reads_check(earlier, flat));
            checks.push(reads_check(flat, earlier));
        }
    }

    checks
}

/// The assertion that refuses a field of the type of `reader`, a flattened field,
/// with an alias at a name at which the type of `read`, another flattened field, holds a field, at any depth of either.
/// It points at `reader`, whose type holds the alias.
fn reads_check(reader: &Field, read: &Field) -> TokenStream {
    let reader_names = names_of(reader.ty());
    let read_names = names_of(read.ty());
    let message = format!(
        "a field of the flattened field `{}` has an alias at which a field of the flattened field `{}` is stored: \
         where it is missing, it would load that field's value",
        reader.ident(),
        read.ident(),
    );

    let apart = quote! { !::arbordb::data::FieldNames::reads(#reader_names, #read_names) };

    refused_unless(&apart, reader.ident().span(), &message)
}

/// The assertions that refuse, among `fields`, those of the struct variant `variant` of an internally tagged enum,
/// a flattened field whose type holds a field stored at the name of the tag, at any depth:
/// the payload shares the object of the tag, which holds one vnode per name, so the field would replace the tag;
/// then one whose type holds a field with that alias, which would load the tag where it is missing.
/// Each is spanned to the flattened field it refuses.
/// A field of the variant's own stored at that name, or with that alias, is refused at once (`enums::expand`):
/// its name and its aliases are known there.
pub(crate) fn tag_checks(fields: &[Field], variant: &Ident, tag: &str) -> Vec<TokenStream> {
    let flattened: Vec<&Field> = fields.iter().filter(|field| field.attrs().is_flatten()).collect();

    let held = flattened.iter().map(|flat| {
        let names = names_of(flat.ty());
        let message = format!(
            "the flattened field `{}` of variant `{variant}` holds a field stored at the name of the tag \
             \"{tag}\", which it would replace",
            flat.ident(),
        );

        let apart = quote! { !::arbordb::data::FieldNames::holds(#names, #tag) };

        refused_unless(&apart, flat.ident().span(), &message)
    });

    let aliased = flattened.iter().map(|flat| {
        let names = names_of(flat.ty());
        let message = format!(
            "a field of the flattened field `{}` of variant `{variant}` has the alias \"{tag}\", the name of the tag: \
             where it is missing, it would load the tag",
            flat.ident(),
        );

        let apart = quote! { !::arbordb::data::FieldNames::has_alias(#names, #tag) };

        refused_unless(&apart, flat.ident().span(), &message)
    });

    held.chain(aliased).collect()
}
