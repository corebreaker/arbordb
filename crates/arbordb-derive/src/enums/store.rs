//! Store codegen for enum variants, per representation.
//!
//! Each element or field of a variant binds to a name of its own ([`binding`]), and is stored as its
//! `#[arbor(...)]` attributes direct: a field of a struct variant as a field of a struct is
//! ([`store_field`]), an element of a tuple variant at its position ([`Element::store`]).

use super::{
    element::Element,
    repr::EnumRepr,
    shape::Shape,
    variant::{binding, VariantInfo},
};

use crate::{fields::Field, field_code::store_field};
use proc_macro2::TokenStream;
use quote::quote;
use syn::Ident;

/// The body of `store`, after the checks of the names (`flatten::names_checked`): it vacates the place of the vnode,
/// gives it the shape that the representation needs ahead of any variant, then stores the variant that `self` is.
///
/// An enum with no variant has no value, so that nothing ever calls its `store`: a match with no arm says so.
/// It matches the enum itself, since the compiler takes a reference to such an enum for one that may point to a value.
pub(super) fn store_body(variants: &[VariantInfo], repr: &EnumRepr) -> TokenStream {
    if variants.is_empty() {
        return quote! {
            match *self {}
        };
    }

    let vacate = vacate();
    let prelude = repr.store_prelude();
    let arms = variants.iter().map(|info| store_arm(info, repr));

    quote! {
        #vacate
        #prelude

        match self {
            #(#arms)*
        }

        ::core::result::Result::Ok(())
    }
}

/// The first statement of `store`: it vacates the place of the vnode at `__at`,
/// so that no field of another variant survives a change.
///
/// The vnode is removed, but an element of a list is replaced by a `Null` leaf instead,
/// since removing it would shift the elements after it, and the variant would then land on the next one.
/// Nothing is written where no element is yet, as in a list that `store` builds:
/// the variant's first write there adds it.
///
/// It is not the `access::replacement::vacate` of `arbordb`, which an accessor operation runs to offer its vnode:
/// that one writes the `Null` leaf even where no element is yet, since its write carries the vnode on offer,
/// which a cursor takes there.
fn vacate() -> TokenStream {
    quote! {
        if ::core::matches!(
            ::arbordb::path::VPath::last(__at),
            ::core::option::Option::Some(::arbordb::path::Segment::Index(_))
        ) {
            if ::arbordb::access::Reader::exists_at(__writer, __at)? {
                ::arbordb::access::Writer::put_scalar(__writer, __at, ::arbordb::data::Scalar::Null)?;
            }
        } else {
            ::arbordb::access::Writer::remove(__writer, __at)?;
        }
    }
}

/// The `match self` store arm for one variant.
fn store_arm(info: &VariantInfo, repr: &EnumRepr) -> TokenStream {
    let id = info.used_ident();
    let tag = info.tag();

    match info.shape() {
        Shape::Unit => {
            let unit = repr.unit_store(tag);

            quote! {
                Self::#id => {
                    #unit
                }
            }
        }
        Shape::Tuple(elements) => tuple_store_arm(&id, tag, elements, repr),
        Shape::Named(fields) => named_store_arm(&id, tag, fields, repr),
    }
}

/// The store arm of a tuple variant: its tag, then each element it stores, at its position in the payload.
/// A newtype variant stores its element as its payload, any other a list of its elements,
/// which internal tagging keys by position beside the tag instead.
/// A newtype variant whose element it never stores is stored as a unit variant is, as Serde does.
fn tuple_store_arm(id: &Ident, tag: &str, elements: &[Element], repr: &EnumRepr) -> TokenStream {
    let newtype = elements.len() == 1;

    if newtype && elements[0].position().is_none() {
        let unit = repr.unit_store(tag);

        return quote! {
            Self::#id(_) => {
                #unit
            }
        };
    }

    let tag_store = repr.tag_store(tag);
    let payload = repr.payload_store(tag);
    let patterns = elements.iter().map(Element::pattern);
    let stores = elements.iter().map(|element| element.store(repr, newtype));

    // A list holds the elements, but for a newtype variant, whose element is the payload,
    // and under internal tagging, which stores them in the object of the tag.
    let list = if newtype || repr.is_internal() {
        quote! {}
    } else {
        quote! {
            ::arbordb::access::Writer::ensure_container(__writer, __payload, true)?;
        }
    };

    quote! {
        Self::#id(#(#patterns),*) => {
            #tag_store
            let __payload: &::arbordb::path::VPath = #payload;
            #list
            #(#stores)*
        }
    }
}

/// The store arm of a struct variant: its tag, then each field it stores, as a field of a struct is,
/// into the object of its payload, which internal tagging shares with the tag.
fn named_store_arm(id: &Ident, tag: &str, fields: &[Field], repr: &EnumRepr) -> TokenStream {
    let tag_store = repr.tag_store(tag);
    let payload = repr.payload_store(tag);
    let object = quote! { __payload };

    // Only the fields in shape are bound: the others are never stored.
    let patterns = fields
        .iter()
        .enumerate()
        .filter(|(_, field)| field.attrs().in_shape())
        .map(|(index, field)| {
            let ident = field.used_ident();
            let bind = binding(index);

            quote! { #ident: #bind }
        });

    let stores = fields.iter().enumerate().map(|(index, field)| {
        let bind = binding(index);

        store_field(field, &quote! { #bind }, &object)
    });

    // The prelude of internal tagging has already shaped the object that the tag and the fields share.
    let ensure = if repr.is_internal() {
        quote! {}
    } else {
        quote! {
            ::arbordb::access::Writer::ensure_container(__writer, __payload, false)?;
        }
    };

    quote! {
        Self::#id { #(#patterns,)* .. } => {
            #tag_store
            let __payload: &::arbordb::path::VPath = #payload;
            #ensure
            #(#stores)*
        }
    }
}
