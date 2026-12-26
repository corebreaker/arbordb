//! The constants by which the `AData` impl of a type tells how it stores its values (`arbordb::data::Stored`):
//! as an object whose fields it tells, for a struct ([`of_struct`]),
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

use crate::{field_code::data, fields::Field, missing::Part};
use proc_macro2::TokenStream;
use quote::quote;
use syn::ext::IdentExt;

/// The constants of a struct whose fields are `fields`: an object, never a scalar,
/// whose fields are those in shape, since no value holds any other.
/// `AData::FIELDS` tells the names of each, and the other two, how its type stores its own values.
pub(crate) fn of_struct(fields: &[Field]) -> TokenStream {
    let stored = || fields.iter().filter(|field| field.attrs().in_shape());

    let named = stored().map(named);
    let types = types(stored().map(Field::part));
    let own = told(&types, &quote! { STORED });
    let or_delegated = told(&types, &quote! { STORED_OR_DELEGATED });

    quote! {
        const FIELDS: &'static [::arbordb::data::StoredField] = &[#(#named),*];
        const STORED: ::arbordb::data::Stored =
            ::arbordb::data::Stored::Struct(<Self as ::arbordb::data::AData>::FIELDS, #own);
        const STORED_OR_DELEGATED: ::arbordb::data::Stored =
            ::arbordb::data::Stored::Struct(<Self as ::arbordb::data::AData>::FIELDS, #or_delegated);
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
pub(crate) fn of_untagged<'p>(elements: impl Iterator<Item = Part<'p>>) -> TokenStream {
    let types = types(elements);
    let own = told(&types, &quote! { STORED });
    let or_delegated = told(&types, &quote! { STORED_OR_DELEGATED });

    quote! {
        const STORED: ::arbordb::data::Stored = ::arbordb::data::Stored::one_of(#own);
        const STORED_OR_DELEGATED: ::arbordb::data::Stored = ::arbordb::data::Stored::one_of(#or_delegated);
    }
}

/// What names `field`, for `AData::FIELDS`: its identifier, by which a column names it, a raw one without its `r#`,
/// then the names at which `load` looks for it, in turn: the one at which it is stored, then its aliases,
/// or none for a flattened field, since the object of the struct holds the fields of its type.
fn named(field: &Field) -> TokenStream {
    let ident = field.ident().unraw().to_string();

    if field.attrs().is_flatten() {
        return quote! { (#ident, &[]) };
    }

    let (name, aliases) = (field.name(), field.attrs().aliases());

    quote! { (#ident, &[#name, #(#aliases),*]) }
}

/// The types of `parts`, each as the code that names it as `AData`: it takes a while to build,
/// so it is built once for the two constants. `None` for a part that a function of the user's own stores.
fn types<'p>(parts: impl Iterator<Item = Part<'p>>) -> Vec<Option<TokenStream>> {
    parts
        .map(|(ty, attrs)| attrs.store_fn().is_none().then(|| data(ty)))
        .collect()
}

/// How each of `types` stores its values, as its `constant` tells, an expression of type `&[Stored]`:
/// a function of the user's own (`store_with`, `with`) may store anything in place of the type.
fn told(types: &[Option<TokenStream>], constant: &TokenStream) -> TokenStream {
    let types = types.iter().map(|data| match data {
        Some(data) => quote! { #data::#constant },
        None => quote! { ::arbordb::data::Stored::Any },
    });

    quote! { &[#(#types),*] }
}
