//! The code that stores and loads one named field, of a struct or of a struct variant of an enum,
//! as its `#[arbor(...)]` attributes direct: its name and aliases, the skip family, its default,
//! a custom store or load, or its flattening into the object that holds it.
//!
//! Each takes the object that holds the field as an expression of type `&VPath`,
//! and leaves the generated code's `writer` or `reader` to the caller's scope.

use crate::{fields::Field, flatten::merge_checked};
use proc_macro2::TokenStream;
use quote::quote;

/// The statements that store `field`, whose value `value` borrows, into the object at `object`, a `&VPath`:
/// at its name, or, flattened, at the object itself, whose fields its own merge into.
/// Nothing for a field out of shape (`skip`, `skip_store`), which is never stored.
pub(crate) fn store_field(field: &Field, value: &TokenStream, object: &TokenStream) -> TokenStream {
    if !field.attrs().in_shape() {
        return quote! {};
    }

    // Flattened: store the value at the object itself, merging its fields in.
    // Its type must be `AFlatten`, stored as an object that merges into the one there.
    if field.attrs().is_flatten() {
        let ty = field.ty();
        let checked = merge_checked(ty);

        return quote! {
            #checked
            <#ty as ::arbordb::data::AData>::store(#value, writer, #object)?;
        };
    }

    let stored = field.name();

    // `store_with` / `with` replace the field type's `AData::store`.
    let store = match field.attrs().store_fn() {
        Some(path) => quote! {
            #path(#value, writer, &#object.child_name(#stored))?;
        },
        None => quote! {
            ::arbordb::data::AData::store(#value, writer, &#object.child_name(#stored))?;
        },
    };

    match field.attrs().skip_store_if() {
        Some(predicate) => quote! {
            if !#predicate(#value) {
                #store
            }
        },
        None => store,
    }
}

/// The expression of the value of `field`, loaded from the object at `object`, a `&VPath`,
/// which returns on an error with `?`: the default of a field that is never loaded (`skip`, `skip_store`,
/// `skip_load`), the object itself for a flattened one, else the field at its name, or at its first alias present,
/// falling back to its default, if it has one, when none is.
/// An index column reads the field at the same names, but never its default (`index::indexed_impl`).
/// No other field of the object, nor the tag, is stored at an alias: the derive refuses such an alias,
/// at once or in a constant (`fields::aliases_apart`, `enums::expand`, `flatten::alias_checks`, `flatten::tag_checks`).
pub(crate) fn load_field(field: &Field, object: &TokenStream) -> TokenStream {
    let ty = field.ty();
    let stored = field.name();

    // Out of shape or `skip_load`: never read the vnode — produce the default.
    if !field.attrs().loads_from_node() {
        return field.attrs().default_expr();
    }

    // Flattened: the value occupies the object itself, so load from it directly.
    if field.attrs().is_flatten() {
        return quote! {
            <#ty as ::arbordb::data::AData>::load(reader, #object)?
        };
    }

    // `load_with` / `with` replace the field type's `AData::load`.
    let load_fn = field.attrs().load_fn();
    let load_from = |name: TokenStream| match &load_fn {
        Some(path) => quote! { #path(reader, &#name)? },
        None => quote! { <#ty as ::arbordb::data::AData>::load(reader, &#name)? },
    };

    // Fast path: no aliases and no default — load straight from the stored name.
    if field.attrs().aliases().is_empty() && field.attrs().field_default().is_none() {
        return load_from(quote! { #object.child_name(#stored) });
    }

    // Resolve the primary name, then each alias in order; on none present fall
    // back to the default when set, else to a direct (erroring) primary load.
    let aliases = field.attrs().aliases();
    let chosen_load = load_from(quote! { #object.child_name(__candidate) });
    let fallback = match field.attrs().field_default() {
        Some(_) => field.attrs().default_expr(),
        None => load_from(quote! { #object.child_name(#stored) }),
    };

    quote! {
        {
            let mut __chosen: ::core::option::Option<&str> = ::core::option::Option::None;
            for __candidate in [#stored, #(#aliases),*] {
                if ::arbordb::access::Reader::exists_at(reader, &#object.child_name(__candidate))? {
                    __chosen = ::core::option::Option::Some(__candidate);

                    break;
                }
            }

            match __chosen {
                ::core::option::Option::Some(__candidate) => #chosen_load,
                ::core::option::Option::None => #fallback,
            }
        }
    }
}
