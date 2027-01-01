//! The layout of a struct as an object, which holds each field at its name,
//! or, flattened, the fields of its type beside those of the struct.

use proc_macro2::TokenStream;
use quote::quote;

use super::{borrowed::borrowed, layout::Layout};
use crate::{
    encoding::{self, Held},
    field_code::{load_field, store_field},
    fields::Field,
    missing::object_checked,
    stored,
};

/// The layout of a struct whose fields are `fields`, each of which is stored into the struct's own object,
/// at `__at`, and loaded from it. Those of a `packed` struct are read through a copy.
pub(super) fn layout(fields: &[Field], packed: bool) -> Layout {
    let object = quote! { __at };

    // Only in-shape fields are written; `skip_store_if` makes the write conditional,
    // and `store_with` / `with` replace the field type's `AData::store`.
    let stores = fields
        .iter()
        .map(|field| store_field(field, &borrowed(field, packed), &object));

    let loads = fields.iter().map(|field| {
        let ident = field.used_ident();
        let load = load_field(field, &object);

        quote! {
            #ident: #load,
        }
    });

    Layout {
        told:        stored::of_struct(fields),
        store:       quote! {
            ::arbordb::access::Writer::ensure_container(__writer, __at, false)?;
            #(#stores)*
        },
        looked_at:   object_checked(&quote! { <Self as ::arbordb::data::AData>::MAY_BE_MISSING }, &object),
        loads:       quote! { #(#loads)* },
        encode_node: encode_node(fields, packed),
    }
}

/// The `encode_node` of the struct, which writes the object of the fields that it stores.
/// None where only a `Writer` takes one of them ([`encoding`]).
fn encode_node(fields: &[Field], packed: bool) -> Option<TokenStream> {
    if fields.iter().any(|field| field.attrs().needs_writer()) {
        return None;
    }

    let held = fields.iter().filter(|field| field.attrs().in_shape()).map(|field| {
        let vnode = Held::field(field.ty(), field.attrs(), borrowed(field, packed));

        (field.name().to_string(), vnode)
    });
    let object = encoding::object(held.collect());

    Some(encoding::encode_node(&quote! { ::core::result::Result::Ok(#object) }))
}
