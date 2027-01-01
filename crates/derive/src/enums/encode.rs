//! `encode_node` codegen for enum variants, per representation: it writes the bytes of the value that `store` would
//! build ([`store`](super::store)), each variant as one vnode.

use proc_macro2::TokenStream;
use quote::{quote, quote_spanned, ToTokens};

use super::{
    element::Element,
    repr::EnumRepr,
    shape::Shape,
    variant::{binding, VariantInfo},
};

use crate::{
    encoding::{self, encoded, list, object, Held},
    place::on_type,
};

/// What a variant holds beside its tag.
enum Payload<'v> {
    /// The element of a newtype variant, which is the payload itself.
    Element(&'v Element<'v>),
    /// The elements that any other tuple variant stores, in order.
    Elements(Vec<&'v Element<'v>>),
    /// The fields that a struct variant stores, each with its name.
    Fields(Vec<(String, Held<'v>)>),
}

impl<'v> Payload<'v> {
    /// The payload of the variant `info`. None for a unit variant,
    /// and for a newtype one that never stores its element, which is stored as a unit variant is.
    fn of(info: &'v VariantInfo) -> Option<Self> {
        match info.shape() {
            Shape::Unit => None,
            Shape::Tuple(elements) if elements.len() == 1 => info.bare_element().map(Self::Element),
            Shape::Tuple(elements) => {
                let stored = elements.iter().filter(|element| element.position().is_some());

                Some(Self::Elements(stored.collect()))
            }
            Shape::Named(fields) => {
                let stored = fields.iter().enumerate().filter(|(_, field)| field.attrs().in_shape());
                let named = stored.map(|(index, field)| {
                    let held = Held::field(field.ty(), field.attrs(), binding(index).into_token_stream());

                    (field.name().to_string(), held)
                });

                Some(Self::Fields(named.collect()))
            }
        }
    }

    /// The payload, where it stands on its own: the element, the list of the elements, or the object of the fields.
    fn held(self) -> Held<'v> {
        match self {
            Self::Element(element) => held_element(element),
            Self::Elements(elements) => Held::Payload(list(elements.into_iter().map(held_element).collect())),
            Self::Fields(fields) => Held::Payload(object(fields)),
        }
    }

    /// What the payload holds, each with its name in the object that holds the tag too (internal tagging):
    /// an element is named after its position.
    fn beside_tag(self) -> Vec<(String, Held<'v>)> {
        let elements = match self {
            Self::Element(element) => vec![element],
            Self::Elements(elements) => elements,
            Self::Fields(fields) => return fields,
        };

        elements
            .into_iter()
            .filter_map(|element| Some((element.position()?.to_string(), held_element(element))))
            .collect()
    }
}

/// `element`, which its variant stores.
fn held_element<'v>(element: &'v Element<'v>) -> Held<'v> {
    Held::field(element.ty(), element.attrs(), element.binding().into_token_stream())
}

/// The `encode_node` of the enum, which writes the variant that `self` is, after the statements `checked`.
/// None where no variant is written straight away, as in an enum that has none: the default of the trait does as much.
///
/// A variant that an untagged enum stores bare, and whose element a function of the user's own stores,
/// is built in memory first, as that default builds any value: no container holds the element ([`encoding`]).
pub(super) fn encode_node(variants: &[VariantInfo], repr: &EnumRepr, checked: &TokenStream) -> Option<TokenStream> {
    let is_built = |info: &&VariantInfo| {
        let bare = info.bare_element().filter(|_| repr.is_untagged());

        bare.is_some_and(|element| element.attrs().needs_writer())
    };
    let (built, written): (Vec<&VariantInfo>, Vec<&VariantInfo>) = variants.iter().partition(is_built);

    if written.is_empty() {
        return None;
    }

    let arms = written.iter().map(|info| {
        let (pattern, encoded) = (info.pattern(), encoded_variant(info, repr));

        quote! {
            #pattern => #encoded,
        }
    });

    let built = (!built.is_empty()).then(|| {
        let ids = built.iter().map(|info| info.used_ident());

        quote! {
            #(Self::#ids { .. })|* => ::arbordb::data::encode_built(self, __enc),
        }
    });

    Some(encoding::encode_node(&quote! {
        #checked

        match self {
            #(#arms)*
            #built
        }
    }))
}

/// The expression that writes the variant `info`, and gives what `encode_node` returns.
///
/// A variant that holds nothing, or a single value at its tag or on its own, takes one call:
/// an enum may have many of them, and the crate of its user compiles the code of each.
fn encoded_variant(info: &VariantInfo, repr: &EnumRepr) -> TokenStream {
    let tag = info.tag();

    match (Payload::of(info), repr) {
        (None, EnumRepr::External) => quote! { ::arbordb::data::encode_unit(#tag, __enc) },
        (
            None,
            EnumRepr::Adjacent {
                tag: name,
                ..
            }
            | EnumRepr::Internal {
                tag: name,
            },
        ) => quote! { ::arbordb::data::encode_tag(#name, #tag, __enc) },
        (None, EnumRepr::Untagged) => quote! {
            ::arbordb::data::NodeEncoder::leaf(__enc, &::arbordb::data::Scalar::Null)
        },
        (Some(Payload::Element(element)), EnumRepr::External) if !element.attrs().needs_writer() => {
            let (ty, value) = (element.ty(), element.binding());
            let data = ty.data();

            quote_spanned! { on_type(ty) => #data::encode_variant(#value, #tag, __enc) }
        }
        (Some(Payload::Element(element)), EnumRepr::Untagged) => {
            encoded(element.ty(), &element.binding().into_token_stream())
        }
        (Some(payload), _) => {
            let vnode = tagged(tag, payload, repr);

            quote! { ::core::result::Result::Ok(#vnode) }
        }
    }
}

/// The vnode of a variant that holds `payload`, with its `tag` where the representation has it.
fn tagged(tag: &str, payload: Payload, repr: &EnumRepr) -> TokenStream {
    match repr {
        EnumRepr::External => object(vec![(tag.to_string(), payload.held())]),
        EnumRepr::Adjacent {
            tag: name,
            content,
        } => object(vec![(name.clone(), Held::Tag(tag)), (content.clone(), payload.held())]),
        EnumRepr::Internal {
            tag: name,
        } => {
            let mut held = vec![(name.clone(), Held::Tag(tag))];
            held.extend(payload.beside_tag());

            object(held)
        }
        EnumRepr::Untagged => payload.held().vnode(),
    }
}
