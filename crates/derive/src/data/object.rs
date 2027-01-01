//! The layout of a struct as an object, which holds each field at its name,
//! or, flattened, the fields of its type beside those of the struct.
//!
//! The struct tells its fields one by one ([`tell_parts`]), and its `store` is no more than that:
//! so its code stands once, whether it is stored, written, or flattened into another one.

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

    let loads = fields.iter().map(|field| {
        let ident = field.used_ident();
        let load = load_field(field, &object);

        quote! {
            #ident: #load,
        }
    });

    Layout {
        told:        stored::of_struct(fields),
        store:       store(fields, packed, &object),
        looked_at:   object_checked(&quote! { <Self as ::arbordb::data::AData>::MAY_BE_MISSING }, &object),
        loads:       quote! { #(#loads)* },
        encode_node: encode_node(fields, packed),
    }
}

/// The statements that store the struct into the object at `object`, a `&VPath`: the object, then each field.
/// Those of a packed struct, which tells none of them, stand there one after the other.
fn store(fields: &[Field], packed: bool, object: &TokenStream) -> TokenStream {
    if !packed {
        return quote! { ::arbordb::data::store_parts(self, __writer, #object)?; };
    }

    let stores = fields
        .iter()
        .map(|field| store_field(field, &borrowed(field, packed), object));

    quote! {
        ::arbordb::access::Writer::ensure_container(__writer, #object, false)?;
        #(#stores)*
    }
}

/// The `tell_parts` of the struct, after the statements `checked`: it tells each field that the struct stores,
/// in the order of their declaration, by reference.
/// None for a packed struct, whose fields no reference may point at:
/// the default of the trait has its `store` write them.
pub(crate) fn tell_parts(fields: &[Field], packed: bool, checked: &TokenStream) -> Option<TokenStream> {
    let tells = fields.iter().filter(|field| field.attrs().in_shape()).map(|field| {
        let held = Held::field(field.ty(), field.attrs(), borrowed(field, packed));

        held.told(field.name())
    });

    (!packed).then(|| {
        quote! {
            #[inline]
            fn tell_parts<'__t, __P: ::arbordb::data::Tell<'__t>>(&'__t self, __parts: &mut __P) {
                #checked
                #(#tells)*
            }
        }
    })
}

/// The `encode_node` of the struct, which writes the object of the fields that it stores.
/// Where only a `Writer` takes one of them ([`encoding`]), the object is that of the fields that the struct tells:
/// none for a packed struct, which tells none.
fn encode_node(fields: &[Field], packed: bool) -> Option<TokenStream> {
    if fields.iter().any(|field| field.attrs().needs_writer()) {
        return (!packed).then(|| encoding::encode_node(&quote! { ::arbordb::data::encode_parts(self, __enc) }));
    }

    let held = fields.iter().filter(|field| field.attrs().in_shape()).map(|field| {
        let held = Held::field(field.ty(), field.attrs(), borrowed(field, packed));

        (field.name().to_string(), held)
    });
    let object = encoding::object(held.collect());

    Some(encoding::encode_node(&quote! { ::core::result::Result::Ok(#object) }))
}
