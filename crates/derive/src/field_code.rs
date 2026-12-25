//! The code that stores and loads one named field, of a struct or of a struct variant of an enum,
//! as its `#[arbor(...)]` attributes direct: its name and aliases, the skip family, its default,
//! a custom store or load, or its flattening into the object that holds it.
//! An element of a tuple variant is stored and loaded by the same steps, at its position
//! ([`store_value`], [`store_unless`], [`load_value`]).
//!
//! Each takes the object that holds the field as an expression of type `&VPath`,
//! and leaves the generated code's `__writer` or `__reader` to the caller's scope.
//!
//! The code that asks something of the type of the field, or of a function that an attribute names,
//! stands at that type, or at the path of that function, where the compiler then reports what it lacks (`place`).

use crate::{
    fields::Field,
    flatten::merge_checked,
    place::{as_trait, moved, on, on_type},
    vpath::child_name,
};

use proc_macro2::TokenStream;
use quote::{quote, quote_spanned};
use syn::{Path, Type};

/// The statements that store `field`, whose value `value` borrows, into the object at `object`, a `&VPath`:
/// at its name, or, flattened, at the object itself, whose fields its own merge into.
/// Nothing for a field out of shape (`skip`, `skip_store`), which is never stored.
pub(crate) fn store_field(field: &Field, value: &TokenStream, object: &TokenStream) -> TokenStream {
    if !field.attrs().in_shape() {
        return quote! {};
    }

    let ty = field.ty();

    // Flattened: store the value at the object itself, merging its fields in.
    // Its type must be `AFlatten`, stored as an object that merges into the one there.
    if field.attrs().is_flatten() {
        let checked = merge_checked(ty);
        let store = store_value(ty, None, value, object);

        return quote! {
            #checked
            #store
        };
    }

    let path = child_name(object, field.name());
    let store = store_value(ty, field.attrs().store_fn().as_ref(), value, &quote! { &#path });

    store_unless(field.attrs().skip_store_if(), value, store)
}

/// The statement that stores the value that `value` borrows, of the type `ty`, at `path`, a `&VPath`:
/// through `store_fn` (`store_with` / `with`), if there is one, in place of the `AData::store` of the type.
pub(crate) fn store_value(ty: &Type, store_fn: Option<&Path>, value: &TokenStream, path: &TokenStream) -> TokenStream {
    let Some(store_fn) = store_fn else {
        let data = data(ty);

        return quote_spanned! { on_type(ty) =>
            #data::store(#value, __writer, #path)?;
        };
    };

    let place = on(store_fn);
    let (value, path) = (moved(value, place), moved(path, place));

    quote_spanned! { place =>
        #store_fn(#value, __writer, #path)?;
    }
}

/// `store`, the statements that store the value that `value` borrows,
/// unless `predicate` (`skip_store_if`), if there is one, leaves it out.
pub(crate) fn store_unless(predicate: Option<&Path>, value: &TokenStream, store: TokenStream) -> TokenStream {
    let Some(predicate) = predicate else {
        return store;
    };

    let place = on(predicate);
    let value = moved(value, place);

    quote_spanned! { place =>
        if !#predicate(#value) {
            #store
        }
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
        return field.attrs().default_expr(ty);
    }

    // Flattened: the value occupies the object itself, so load from it directly.
    if field.attrs().is_flatten() {
        return load_value(ty, None, object);
    }

    let load_fn = field.attrs().load_fn();
    let load_from = |name: TokenStream| {
        let path = child_name(object, name);

        load_value(ty, load_fn.as_ref(), &quote! { &#path })
    };

    // Fast path: no aliases and no default — load straight from the stored name.
    if field.attrs().aliases().is_empty() && field.attrs().field_default().is_none() {
        return load_from(quote! { #stored });
    }

    // Resolve the primary name, then each alias in order; on none present fall
    // back to the default when set, else to a direct (erroring) primary load.
    let aliases = field.attrs().aliases();
    let candidate = child_name(object, quote! { __candidate });
    let chosen_load = load_from(quote! { __candidate });
    let fallback = match field.attrs().field_default() {
        Some(_) => field.attrs().default_expr(ty),
        None => load_from(quote! { #stored }),
    };

    quote! {
        {
            let mut __chosen: ::core::option::Option<&::core::primitive::str> = ::core::option::Option::None;
            for __candidate in [#stored, #(#aliases),*] {
                if ::arbordb::access::Reader::exists_at(__reader, &#candidate)? {
                    __chosen = ::core::option::Option::Some(__candidate);

                    break;
                }
            }

            match __chosen {
                ::core::option::Option::None => #fallback,
                ::core::option::Option::Some(__candidate) => #chosen_load,
            }
        }
    }
}

/// The expression of a value of the type `ty`, loaded from `path`, a `&VPath`, which returns on an error with `?`:
/// through `load_fn` (`load_with` / `with`), if there is one, in place of the `AData::load` of the type.
pub(crate) fn load_value(ty: &Type, load_fn: Option<&Path>, path: &TokenStream) -> TokenStream {
    let Some(load_fn) = load_fn else {
        let data = data(ty);

        return quote_spanned! { on_type(ty) => #data::load(__reader, #path)? };
    };

    let place = on(load_fn);
    let path = moved(path, place);

    quote_spanned! { place => #load_fn(__reader, #path)? }
}

/// `<ty as AData>`, by which the code of the derive names what `ty`, the type of a field, holds as `AData`.
pub(crate) fn data(ty: &Type) -> TokenStream {
    as_trait(ty, quote! { ::arbordb::data::AData }, ty)
}

/// Whether `constant`, a constant of `AData` of type `bool`, holds for one of `types`, those of fields:
/// an expression of that type, or `None` for no type.
pub(crate) fn any<'t>(types: impl IntoIterator<Item = &'t Type>, constant: &TokenStream) -> Option<TokenStream> {
    let constants: Vec<TokenStream> = types
        .into_iter()
        .map(|ty| {
            let data = data(ty);

            quote! { #data::#constant }
        })
        .collect();

    (!constants.is_empty()).then(|| quote! { #(#constants)||* })
}
