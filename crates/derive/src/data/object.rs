//! The layout of a struct as an object, which holds each field at its name,
//! or, flattened, the fields of its type beside those of the struct.

use super::{borrowed::borrowed, layout::Layout};
use crate::{
    field_code::{load_field, store_field, store_unless},
    fields::Field,
    missing::object_checked,
    place::on_type,
    stored,
};

use proc_macro2::TokenStream;
use quote::{quote, quote_spanned};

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

/// The `encode_node` of the struct, which emits its fields in stored-name order (the order a `BTreeMap` — and so the
/// `Value` default — would), children first, then the object vnode.
/// A `skip_store_if` field is pushed conditionally; the remaining entries stay sorted, which `object` requires.
///
/// None where a field is flattened, which merges another value's fields into this object and so needs a runtime merge,
/// or has a custom `store_with`, which is a `Writer`-based store, not a blob emission.
fn encode_node(fields: &[Field], packed: bool) -> Option<TokenStream> {
    let mut sorted: Vec<&Field> = fields.iter().filter(|field| field.attrs().in_shape()).collect();
    let simple = sorted
        .iter()
        .all(|field| !field.attrs().is_flatten() && field.attrs().store_fn().is_none());

    if !simple {
        return None;
    }

    sorted.sort_by(|a, b| a.name().cmp(b.name()));

    let count = sorted.len();
    let pushes = sorted.iter().map(|field| {
        let (ty, stored) = (field.ty(), field.name());
        let (data, value) = (ty.data(), borrowed(field, packed));

        let emit = quote_spanned! { on_type(ty) =>
            let __off = #data::encode_node(#value, __enc)?;
            ::std::vec::Vec::push(&mut __entries, (#stored, __off));
        };

        store_unless(field.attrs().skip_store_if(), &value, emit)
    });

    Some(quote! {
        fn encode_node(
            &self,
            __enc: &mut ::arbordb::data::NodeEncoder,
        ) -> ::arbordb::AdbResult<::core::primitive::u32> {
            ::arbordb::data::NodeEncoder::begin(__enc)?;

            let mut __entries: ::std::vec::Vec<(&::core::primitive::str, ::core::primitive::u32)> =
                ::std::vec::Vec::with_capacity(#count);
            #(#pushes)*

            ::core::result::Result::Ok(::arbordb::data::NodeEncoder::object(__enc, &__entries))
        }
    })
}
