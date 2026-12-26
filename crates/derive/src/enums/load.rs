//! Load codegen for enum variants, per representation.
//!
//! Each element or field of a variant is loaded as its `#[arbor(...)]` attributes direct:
//! a field of a struct variant as a field of a struct is ([`load_field`]),
//! an element of a tuple variant from its position ([`Element::load`]).

use super::{
    element::Element,
    repr::EnumRepr,
    shape::Shape,
    variant::{binding, VariantInfo},
};

use crate::{
    field_type::FieldType,
    fields::Field,
    field_code::load_field,
    missing::{container_checked, may_all_be_missing, may_not_end, Part},
};

use proc_macro2::TokenStream;
use quote::quote;
use syn::{Ident, LitStr};

/// The `match __tag` load arm for one variant (external, adjacent or internal tagging).
/// The arm matches the primary tag or any alias, and rebuilds the variant from the payload at `__payload`.
/// No other arm lists any of them, nor is any the tag that the `other` variant stores, which the catch-all loads:
/// the derive refuses a tag that two variants take (`tags::distinct_tags`).
pub(super) fn load_arm(info: &VariantInfo, repr: &EnumRepr) -> TokenStream {
    let id = info.used_ident();
    let tag = info.tag();
    let aliases: Vec<String> = info.aliases().iter().map(LitStr::value).collect();

    let (value, container) = match info.shape() {
        Shape::Unit => {
            return quote! {
                #tag #(| #aliases)* => ::core::result::Result::Ok(Self::#id),
            };
        }
        // The element of a newtype variant is its payload, loaded by a type that looks at the vnode there itself.
        Shape::Tuple(elements) if elements.len() == 1 => {
            let load = elements[0].load(repr, true);

            (quote! { Self::#id(#load) }, None)
        }
        Shape::Tuple(elements) => {
            let loads = elements.iter().map(|element| element.load(repr, false));
            let parts = elements.iter().map(Element::part);

            (
                quote! { Self::#id(#(#loads),*) },
                payload_checked(parts, &quote! { List }, repr),
            )
        }
        Shape::Named(fields) => {
            let object = quote! { __payload };
            let inits = fields.iter().map(|field| {
                let ident = field.used_ident();
                let load = load_field(field, &object);

                quote! { #ident: #load }
            });
            let parts = fields.iter().map(Field::part);

            (
                quote! { Self::#id { #(#inits),* } },
                payload_checked(parts, &quote! { Object }, repr),
            )
        }
    };

    let payload = repr.payload_load();

    quote! {
        #tag #(| #aliases)* => {
            let __payload: &::arbordb::path::VPath = #payload;
            #container

            ::core::result::Result::Ok(#value)
        }
    }
}

/// The statement that looks at the vnode of the payload of a variant, at `__payload`, before its `parts` are loaded,
/// where each of them may be missing (`missing`): it must be of `kind`, a variant of `NodeKind`,
/// a list for the elements of a tuple variant, an object for the fields of a struct one.
/// None under internal tagging, where the payload is the object that the tag was read from.
fn payload_checked<'p>(
    parts: impl IntoIterator<Item = Part<'p>>,
    kind: &TokenStream,
    repr: &EnumRepr,
) -> Option<TokenStream> {
    if repr.is_internal() {
        return None;
    }

    let may_all_be_missing = may_all_be_missing(parts, &quote! { MAY_BE_MISSING });

    Some(container_checked(&may_all_be_missing, kind, &quote! { __payload }))
}

/// Untagged: one attempt block per variant, tried in declaration order; the first
/// that decodes wins.
///
/// A struct variant is tried on an object alone, and a tuple variant of two elements or more on a list alone,
/// so that one whose fields or elements are all defaulted, or skipped, does not take a vnode of another kind:
/// each element or field it loads must then load, at its name, or its position, in the payload at `__at`.
pub(super) fn untagged_arm(info: &VariantInfo, repr: &EnumRepr) -> TokenStream {
    let id = info.used_ident();

    match info.shape() {
        Shape::Unit => untagged_unit(quote! { Self::#id }),
        Shape::Tuple(elements) if elements.len() == 1 => untagged_newtype(&id, &elements[0], repr),
        Shape::Tuple(elements) => {
            let kind = quote! { ::arbordb::NodeKind::List };
            let lets = elements
                .iter()
                .filter(|element| element.attrs().loads_from_node())
                .map(|element| attempt(&element.binding(), element.ty(), &element.load(repr, false)));
            let values = elements.iter().map(element_value);

            untagged_attempt(&kind, repr, lets, quote! { Self::#id(#(#values),*) })
        }
        Shape::Named(fields) => {
            let kind = quote! { ::arbordb::NodeKind::Object };
            let object = quote! { __payload };
            let lets = fields
                .iter()
                .enumerate()
                .filter(|(_, field)| field.attrs().loads_from_node())
                .map(|(index, field)| attempt(&binding(index), field.ty(), &load_field(field, &object)));
            let inits = fields.iter().enumerate().map(|(index, field)| named_init(index, field));

            untagged_attempt(&kind, repr, lets, quote! { Self::#id { #(#inits),* } })
        }
    }
}

/// The attempt of an untagged variant stored as a `Null` leaf, which `value` rebuilds.
fn untagged_unit(value: TokenStream) -> TokenStream {
    quote! {
        match ::arbordb::access::Reader::scalar_at(__reader, __at) {
            ::core::result::Result::Ok(::core::option::Option::Some(::arbordb::data::Scalar::Null)) => {
                return ::core::result::Result::Ok(#value);
            }
            ::core::result::Result::Ok(_) => {}
            ::core::result::Result::Err(__error) => ::arbordb::data::Attempts::failed(&mut __attempts, __error),
        }
    }
}

/// The attempt of an untagged newtype variant, whose element is its payload, at `__at`.
/// The `load` of an element that leads back to the enum fails there, where that of the enum runs already (`loading`).
/// One whose element it never stores is stored as a unit variant is, a `Null` leaf, which it is tried on;
/// one whose element it stores but never loads (`skip_load`) takes whatever vnode is there.
/// Where nothing stands there, one whose element may lead back to the enum without end is not tried (`missing`).
fn untagged_newtype(id: &Ident, element: &Element, repr: &EnumRepr) -> TokenStream {
    if element.position().is_none() {
        let default = element.attrs().default_expr(element.ty());

        return untagged_unit(quote! { Self::#id(#default) });
    }

    if !element.attrs().loads_from_node() {
        let default = element.attrs().default_expr(element.ty());

        return quote! {
            match ::arbordb::access::Reader::exists_at(__reader, __at) {
                ::core::result::Result::Ok(true) => return ::core::result::Result::Ok(Self::#id(#default)),
                ::core::result::Result::Ok(false) => {}
                ::core::result::Result::Err(__error) => ::arbordb::data::Attempts::failed(&mut __attempts, __error),
            }
        };
    }

    let bind = element.binding();
    let value = fallible(element.ty(), &element.load(repr, true));
    let payload = repr.payload_load();
    let attempt = quote! {
        {
            let __payload: &::arbordb::path::VPath = #payload;

            match #value {
                ::core::result::Result::Ok(#bind) => return ::core::result::Result::Ok(Self::#id(#bind)),
                ::core::result::Result::Err(__error) => ::arbordb::data::Attempts::failed(&mut __attempts, __error),
            }
        }
    };

    match may_not_end([element.part()]) {
        Some(may_not_end) => quote! {
            if !(#may_not_end && ::arbordb::data::Attempts::on_nothing(&mut __attempts, __reader, __at)?) #attempt
        },
        None => attempt,
    }
}

/// The attempt block of an untagged struct or tuple variant: on a vnode of the `kind` its payload has,
/// each of `lets` binds an element or a field it loads, or gives the variant up, then `value` rebuilds it.
fn untagged_attempt(
    kind: &TokenStream,
    repr: &EnumRepr,
    lets: impl Iterator<Item = TokenStream>,
    value: TokenStream,
) -> TokenStream {
    let payload = repr.payload_load();

    quote! {
        '__attempt: {
            match ::arbordb::access::Reader::kind_at(__reader, __at) {
                ::core::result::Result::Ok(::core::option::Option::Some(#kind)) => {}
                ::core::result::Result::Ok(_) => break '__attempt,
                ::core::result::Result::Err(__error) => {
                    ::arbordb::data::Attempts::failed(&mut __attempts, __error);
                    break '__attempt;
                }
            }

            let __payload: &::arbordb::path::VPath = #payload;
            #(#lets)*

            return ::core::result::Result::Ok(#value);
        }
    }
}

/// The statement that binds `bind` to the value of `load`, an expression of type `ty` which returns on an error
/// with `?`, or gives the attempt up when it fails.
fn attempt(bind: &Ident, ty: &FieldType, load: &TokenStream) -> TokenStream {
    let value = fallible(ty, load);

    quote! {
        let #bind = match #value {
            ::core::result::Result::Ok(__value) => __value,
            ::core::result::Result::Err(__error) => {
                ::arbordb::data::Attempts::failed(&mut __attempts, __error);
                break '__attempt;
            }
        };
    }
}

/// An expression of type `AdbResult<ty>` that evaluates `load`, an expression of type `ty` which returns on an error
/// with `?`, in a closure of its own: the error ends the attempt, rather than the `load` of the enum.
fn fallible(ty: &FieldType, load: &TokenStream) -> TokenStream {
    // `Ok(load)` would be `Ok(value?)` where `load` is a plain call, which clippy flags in the user's crate.
    quote! {
        (|| -> ::arbordb::AdbResult<#ty> {
            let __value: #ty = #load;

            ::core::result::Result::Ok(__value)
        })()
    }
}

/// The value of an element in an untagged tuple variant:
/// the binding of an element it loads, or the default of one it never loads.
fn element_value(element: &Element) -> TokenStream {
    if element.attrs().loads_from_node() {
        let bind = element.binding();

        return quote! { #bind };
    }

    element.attrs().default_expr(element.ty())
}

/// The initializer of the field declared at `index` in an untagged struct variant:
/// the binding of a field it loads, or the default of one it never loads.
fn named_init(index: usize, field: &Field) -> TokenStream {
    let ident = field.used_ident();

    if field.attrs().loads_from_node() {
        let bind = binding(index);

        return quote! { #ident: #bind };
    }

    let default = field.attrs().default_expr(field.ty());

    quote! { #ident: #default }
}
