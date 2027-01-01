//! The layout of a positional struct (`#[arbor(positional)]`) as a list, which holds each field that it stores
//! at its position (`positions`), in declaration order.
//!
//! The list holds no name, which takes most of the room of a small struct, and is reached by its index at once,
//! where a name is looked for in an object. Its fields are told apart by their order alone:
//! a field added to the struct goes at the end, and one moved, inserted or taken out changes what a stored value means.

use proc_macro2::TokenStream;
use quote::{quote, quote_spanned};

use super::{borrowed::borrowed, layout::Layout};
use crate::{
    encoding::{self, Held},
    field_code::store_value,
    fields::Field,
    place::{moved, on},
    positions::{list_checked, load_at},
    stored,
};

/// The layout of a positional struct whose fields are `fields`, each of which is stored into the struct's own list,
/// at `__at`, and loaded from it. Those of a `packed` struct are read through a copy.
pub(super) fn layout(fields: &[Field], packed: bool) -> Layout {
    let list = quote! { __at };
    let held = held(fields, packed);

    let stores = positioned(fields).map(|(position, field)| {
        let path = field.path(&list);
        let store = store_value(
            field.ty(),
            field.attrs().store_fn(),
            &borrowed(field, packed),
            &quote! { &#path },
        );

        match field.attrs().skip_store_if() {
            Some(_) => quote! {
                if __len > #position {
                    #store
                }
            },
            None => store,
        }
    });

    let loads = fields.iter().map(|field| {
        let (ident, attrs) = (field.used_ident(), field.attrs());
        let load = match field.position() {
            Some(position) if attrs.loads_from_node() => {
                let path = field.path(&list);

                load_at(field.ty(), attrs, position, &quote! { &#path })
            }
            _ => attrs.default_expr(field.ty()),
        };

        quote! {
            #ident: #load,
        }
    });

    Layout {
        told:        stored::of_positional(fields),
        store:       quote! {
            #held
            ::arbordb::data::list_for(__writer, __at, __len)?;
            #(#stores)*
        },
        looked_at:   list_checked(
            fields.iter().map(Field::part),
            &quote! { <Self as ::arbordb::data::AData>::MAY_BE_MISSING },
            &list,
        ),
        loads:       quote! { #(#loads)* },
        encode_node: encode_node(fields, packed),
    }
}

/// The `encode_node` of the struct, which writes the list of the fields that it stores.
/// None for a packed struct where only a `Writer` takes one of them: none of its fields can be told ([`encoding`]).
fn encode_node(fields: &[Field], packed: bool) -> Option<TokenStream> {
    if packed && fields.iter().any(|field| field.attrs().needs_writer()) {
        return None;
    }

    let held = positioned(fields).map(|(_, field)| Held::field(field.ty(), field.attrs(), borrowed(field, packed)));
    let list = encoding::list(held.collect());

    Some(encoding::encode_node(&quote! { ::core::result::Result::Ok(#list) }))
}

/// The fields among `fields` that the struct stores, each after its position.
fn positioned<'f, 'a>(fields: &'f [Field<'a>]) -> impl Iterator<Item = (usize, &'f Field<'a>)> {
    fields.iter().filter_map(|field| Some((field.position()?, field)))
}

/// The statement that binds `__len` to how many elements the list of the struct holds:
/// one for each field that it stores, but for the last one, where its `skip_store_if` leaves it out.
/// The derive refuses that attribute on any other (`positions::none_shifted`).
fn held(fields: &[Field], packed: bool) -> TokenStream {
    let count = positioned(fields).count();
    let left_out = positioned(fields).find_map(|(position, field)| {
        let predicate = field.attrs().skip_store_if()?;

        let place = on(predicate);
        let value = moved(&borrowed(field, packed), place);

        Some(quote_spanned! { place => if #predicate(#value) { #position } else { #count } })
    });
    let len = left_out.unwrap_or_else(|| quote! { #count });

    quote! {
        let __len: ::core::primitive::usize = #len;
    }
}
