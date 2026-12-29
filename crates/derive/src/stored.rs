//! The constants by which the `AData` impl of a type tells how it stores its values (`arbordb::data::Stored`):
//! as an object whose fields it tells, for a struct ([`of_struct`]),
//! as a list whose fields it tells, for a positional one ([`of_positional`]),
//! as a container of which it tells nothing, for a tagged enum ([`of_tagged`]),
//! or as one of its elements, bare, for an untagged one ([`of_untagged`]).
//!
//! A column of an index may name a field of a field (`columns(order.id)`), at any depth.
//! The derive of the index sees nothing of the type of a field but its name: it asks the type itself,
//! by these constants, whether it stores the next field on the way, and at which names (`index::indexed_impl`).
//! The type never sees whether an index asks: it tells its fields in any case.
//!
//! `AData::STORED` takes the same constant of the type of each part, a field or an element,
//! and `AData::STORED_OR_DELEGATED`, which looks into no type stored as another one, that one of theirs (`convert`).

use proc_macro2::TokenStream;
use quote::quote;
use syn::ext::IdentExt;

use crate::{fields::Field, missing::Part};

/// The constants of a struct whose fields are `fields`: an object, never a scalar,
/// whose fields are those in shape, since no value holds any other.
/// `AData::FIELDS` tells the names of each, and the other two, how its type stores its own values.
pub(crate) fn of_struct(fields: &[Field]) -> TokenStream {
    of_fields(fields, &quote! { Struct }, named)
}

/// The constants of a positional struct whose fields are `fields`: a list, never a scalar,
/// which holds those in shape, each at its index there. A column names one by its identifier, as that of any struct.
pub(crate) fn of_positional(fields: &[Field]) -> TokenStream {
    of_fields(fields, &quote! { Positional }, unnamed)
}

/// The constants of a struct whose fields are `fields`, the container of which `stored` tells, a variant of `Stored`:
/// `field` gives what `AData::FIELDS` tells of each field in shape.
fn of_fields(fields: &[Field], stored: &TokenStream, field: fn(&Field) -> TokenStream) -> TokenStream {
    let in_shape = || fields.iter().filter(|field| field.attrs().in_shape());

    let fields = in_shape().map(field);
    let own = told(in_shape().map(Field::part), &quote! { STORED });
    let or_delegated = told(in_shape().map(Field::part), &quote! { STORED_OR_DELEGATED });

    quote! {
        const FIELDS: &'static [::arbordb::data::StoredField] = &[#(#fields),*];
        const STORED: ::arbordb::data::Stored =
            ::arbordb::data::Stored::#stored(<Self as ::arbordb::data::AData>::FIELDS, #own);
        const STORED_OR_DELEGATED: ::arbordb::data::Stored =
            ::arbordb::data::Stored::#stored(<Self as ::arbordb::data::AData>::FIELDS, #or_delegated);
    }
}

/// The constant of a tagged enum, which is never stored as a scalar: it stores an object, whatever its variant,
/// a unit one included, that holds the payload under the tag (external), or beside a field that holds the tag
/// (internal, adjacent). It tells no field of that object, which depend on the variant.
pub(crate) fn of_tagged() -> TokenStream {
    quote! {
        const STORED: ::arbordb::data::Stored = ::arbordb::data::Stored::Container;
    }
}

/// The constants of an untagged enum, which stores the payload of its variant bare.
/// It may so be stored as a scalar where one of `elements` may, those that its newtype variants store bare:
/// any other variant stores a container, or a `Null` leaf.
pub(crate) fn of_untagged<'p>(elements: impl Iterator<Item = Part<'p>> + Clone) -> TokenStream {
    let own = told(elements.clone(), &quote! { STORED });
    let or_delegated = told(elements, &quote! { STORED_OR_DELEGATED });

    quote! {
        const STORED: ::arbordb::data::Stored = ::arbordb::data::Stored::one_of(#own);
        const STORED_OR_DELEGATED: ::arbordb::data::Stored = ::arbordb::data::Stored::one_of(#or_delegated);
    }
}

/// What names `field`, a field of a positional struct, for `AData::FIELDS`: its identifier, by which a column names it,
/// a raw one without its `r#`, then no name at which `load` looks for it.
fn unnamed(field: &Field) -> TokenStream {
    let ident = field.ident().unraw().to_string();

    quote! { (#ident, &[]) }
}

/// What names `field`, for `AData::FIELDS`: its identifier, by which a column names it, a raw one without its `r#`,
/// then the names at which `load` looks for it, in turn: the one at which it is stored, then its aliases,
/// or none for a flattened field, since the object of the struct holds the fields of its type.
fn named(field: &Field) -> TokenStream {
    if field.attrs().is_flatten() {
        return unnamed(field);
    }

    let ident = field.ident().unraw().to_string();
    let (name, aliases) = (field.name(), field.attrs().aliases());

    quote! { (#ident, &[#name, #(#aliases),*]) }
}

/// How the type of each of `parts` stores its values, as its `constant` tells, an expression of type `&[Stored]`:
/// a function of the user's own (`store_with`, `with`) may store anything in place of the type.
fn told<'p>(parts: impl Iterator<Item = Part<'p>>, constant: &TokenStream) -> TokenStream {
    let types = parts.map(|(ty, attrs)| {
        if attrs.store_fn().is_some() {
            return quote! { ::arbordb::data::Stored::Any };
        }

        let data = ty.data();

        quote! { #data::#constant }
    });

    quote! { &[#(#types),*] }
}
