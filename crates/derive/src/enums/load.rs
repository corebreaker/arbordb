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
    missing::{may_all_be_missing, may_not_end, object_checked},
    positions::{list_checked, stored},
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

            (quote! { Self::#id(#(#loads),*) }, list_payload_checked(elements, repr))
        }
        Shape::Named(fields) => {
            let object = quote! { __payload };
            let inits = fields.iter().map(|field| {
                let ident = field.used_ident();
                let load = load_field(field, &object);

                quote! { #ident: #load }
            });

            (
                quote! { Self::#id { #(#inits),* } },
                object_payload_checked(fields, repr),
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

/// The statement that looks at the payload of a tuple variant of several `elements`, at `__payload`,
/// before any of them is loaded: a list, which holds no more elements than the variant stores (`positions`).
/// None under internal tagging, where the payload is the object that the tag was read from:
/// an element stands there at a name, and one that the variant does not know is ignored, as any field is.
fn list_payload_checked(elements: &[Element], repr: &EnumRepr) -> Option<TokenStream> {
    if !repr.stores_list(false) {
        return None;
    }

    let parts = elements.iter().map(Element::part);
    let may_all_be_missing = may_all_be_missing(parts.clone(), &quote! { MAY_BE_MISSING });

    Some(list_checked(parts, &may_all_be_missing, &quote! { __payload }))
}

/// The statement that looks at the payload of a struct variant, at `__payload`, before any of its `fields` is loaded,
/// where each of them may be missing (`missing`): it must be an object.
/// None under internal tagging, where the payload is the object that the tag was read from.
fn object_payload_checked(fields: &[Field], repr: &EnumRepr) -> Option<TokenStream> {
    if repr.is_internal() {
        return None;
    }

    let may_all_be_missing = may_all_be_missing(fields.iter().map(Field::part), &quote! { MAY_BE_MISSING });

    Some(object_checked(&may_all_be_missing, &quote! { __payload }))
}

/// Untagged: one attempt block per variant, tried in declaration order; the first
/// that decodes wins.
///
/// A struct variant is tried on an object alone, and a tuple variant of several elements on a list alone,
/// one that holds as many elements as the variant stores, or fewer if the last of them may be missing,
/// so that one whose fields or elements are all defaulted, or skipped, does not take a vnode of another kind,
/// and none takes the list of a longer variant, whose last elements it would lose:
/// each element or field it loads must then load, at its name, or its position, in the payload at `__at`.
pub(super) fn untagged_arm(info: &VariantInfo, repr: &EnumRepr) -> TokenStream {
    let id = info.used_ident();

    match info.shape() {
        Shape::Unit => untagged_unit(quote! { Self::#id }),
        Shape::Tuple(elements) if elements.len() == 1 => untagged_newtype(&id, &elements[0], repr),
        Shape::Tuple(elements) => {
            let lets = elements
                .iter()
                .filter(|element| element.attrs().loads_from_node())
                .map(|element| attempt(&element.binding(), element.ty(), &element.load(repr, false)));
            let values = elements.iter().map(element_value);

            untagged_attempt(
                &list_or_given_up(elements),
                repr,
                lets,
                quote! { Self::#id(#(#values),*) },
            )
        }
        Shape::Named(fields) => {
            let object = quote! { __payload };
            let lets = fields
                .iter()
                .enumerate()
                .filter(|(_, field)| field.attrs().loads_from_node())
                .map(|(index, field)| attempt(&binding(index), field.ty(), &load_field(field, &object)));
            let inits = fields.iter().enumerate().map(|(index, field)| named_init(index, field));

            untagged_attempt(&object_or_given_up(), repr, lets, quote! { Self::#id { #(#inits),* } })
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

/// The statement of an attempt block that gives a struct variant up unless an object stands at `__at`.
fn object_or_given_up() -> TokenStream {
    quote! {
        match ::arbordb::access::Reader::kind_at(__reader, __at) {
            ::core::result::Result::Ok(::core::option::Option::Some(::arbordb::NodeKind::Object)) => {}
            ::core::result::Result::Ok(_) => break '__attempt,
            ::core::result::Result::Err(__error) => {
                ::arbordb::data::Attempts::failed(&mut __attempts, __error);
                break '__attempt;
            }
        }
    }
}

/// The statement of an attempt block that gives a tuple variant of several `elements` up
/// unless a list from which it may load stands at `__at`: one that holds no more elements than the variant stores,
/// nor fewer where the last of them must be there, for the variant would read the others before it failed.
/// It binds `__len` to the number of those that the list holds, which the load of one with a `default` asks for
/// (`positions::load_at`).
fn list_or_given_up(elements: &[Element]) -> TokenStream {
    let most = stored(elements.iter().map(Element::part));
    let last = elements.iter().rfind(|element| element.position().is_some());
    let may_be_missing = may_all_be_missing(last.map(Element::part), &quote! { MAY_BE_MISSING });

    quote! {
        let __len = match ::arbordb::data::elements_if_list(__reader, __at, #most, #may_be_missing) {
            ::core::result::Result::Ok(::core::option::Option::Some(__len)) => __len,
            ::core::result::Result::Ok(::core::option::Option::None) => break '__attempt,
            ::core::result::Result::Err(__error) => {
                ::arbordb::data::Attempts::failed(&mut __attempts, __error);
                break '__attempt;
            }
        };
    }
}

/// The attempt block of an untagged struct or tuple variant: `looked_at` gives the variant up unless its payload
/// is of the kind that it stores, then each of `lets` binds an element or a field it loads, or gives the variant up,
/// and `value` rebuilds it.
fn untagged_attempt(
    looked_at: &TokenStream,
    repr: &EnumRepr,
    lets: impl Iterator<Item = TokenStream>,
    value: TokenStream,
) -> TokenStream {
    let payload = repr.payload_load();

    quote! {
        '__attempt: {
            #looked_at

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
