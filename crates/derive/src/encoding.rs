//! The code of an `AData::encode_node`, which writes the bytes of a value straight away,
//! where the default of the trait has the `store` of the type build the value in memory first.
//!
//! It must write the bytes that the default would (`::arbordb::data::encodes_as_stored`):
//! what a container holds before the container, the elements of a list in order,
//! and the fields of an object in the order of their names, which the derive sorts as it expands ([`object`]).
//!
//! A field that only a `Writer` takes ([`FieldAttrs::needs_writer`]) has no such code.
//! A function of the user's own writes it, and may read or write anywhere in the container that holds the field;
//! or it is flattened, and the derive does not see at which names its type stores its own fields,
//! which go among those of its parent.
//! So a container that holds such a field tells its parts one by one ([`told`]), in the order of its `store`:
//! `::arbordb::data::Parts` keeps what a function writes, and that alone, then writes the bytes of them all.
//!
//! Each vnode here is an expression of type `u32`, its offset, which writes that vnode with all that it holds
//! into the `__enc` of the scope around it, and returns on an error with `?`.

use proc_macro2::TokenStream;
use quote::{quote, quote_spanned};
use syn::Path;

use crate::{
    attr::FieldAttrs,
    field_code::store_unless,
    field_type::FieldType,
    place::{as_trait, moved, on, on_type},
};

/// What a container holds.
pub(crate) enum Held<'a> {
    /// A field, or an element.
    Field {
        /// Its type.
        ty:    &'a FieldType<'a>,
        /// Its attributes.
        attrs: &'a FieldAttrs,
        /// The expression that borrows its value.
        value: TokenStream,
    },
    /// The leaf that holds the tag of a variant.
    Tag(&'a str),
    /// The payload of a variant, a list or an object of its own: the expression that writes its vnode.
    Payload(TokenStream),
}

impl<'a> Held<'a> {
    /// A field, or an element, of the type `ty`, whose attributes are `attrs`, and whose value `value` borrows.
    pub(crate) fn field(ty: &'a FieldType<'a>, attrs: &'a FieldAttrs, value: TokenStream) -> Self {
        Self::Field {
            ty,
            attrs,
            value,
        }
    }

    /// Whether only a `Writer` takes it ([`FieldAttrs::needs_writer`]).
    fn needs_writer(&self) -> bool {
        matches!(self, Self::Field { attrs, .. } if attrs.needs_writer())
    }

    /// The expression that writes its vnode.
    /// Only for what needs no `Writer`: the `encode_node` of its type writes a field,
    /// whatever a `store_with` or a `flatten` would ask for.
    pub(crate) fn vnode(&self) -> TokenStream {
        match self {
            Self::Field {
                ty,
                value,
                ..
            } => {
                let encoded = encoded(ty, value);

                quote_spanned! { on_type(ty) => #encoded? }
            }
            Self::Tag(tag) => quote! { ::arbordb::data::NodeEncoder::text(__enc, #tag)? },
            Self::Payload(vnode) => vnode.clone(),
        }
    }

    /// What leaves it out of some values (`skip_store_if`), if anything does:
    /// the predicate, and the value that this one takes.
    fn left_out(&self) -> Option<(&'a Path, &TokenStream)> {
        match self {
            Self::Field {
                attrs,
                value,
                ..
            } => attrs.skip_store_if().map(|predicate| (predicate, value)),
            Self::Tag(_) | Self::Payload(_) => None,
        }
    }

    /// The statements that tell it to the `__parts` of the scope around it, as the part named `name`:
    /// no name in a list.
    pub(crate) fn told(&self, name: &str) -> TokenStream {
        let (ty, attrs, value) = match self {
            Self::Field {
                ty,
                attrs,
                value,
            } => (ty, attrs, value),
            Self::Tag(tag) => return quote! { ::arbordb::data::Parts::tag(__parts, #name, &#tag); },
            Self::Payload(_) => unreachable!("the payload of a variant stands beside its tag alone"),
        };

        if attrs.is_flatten() {
            let flatten = as_trait(ty, quote! { ::arbordb::data::AFlatten }, ty);

            return quote_spanned! { on_type(ty) => #flatten::tell_parts(#value, __parts); };
        }

        let told = match attrs.store_fn() {
            Some(store_fn) => {
                let place = on(store_fn);
                let value = moved(value, place);

                // The function may fail by an error of its own, which converts to that of ArborDb.
                quote_spanned! { place =>
                    ::arbordb::data::Tell::write(__parts, #name, |__writer, __at| {
                        #store_fn(#value, __writer, __at)?;

                        ::core::result::Result::Ok(())
                    });
                }
            }
            None => {
                let data = ty.data();

                quote_spanned! { on_type(ty) => #data::tell_part(#value, #name, __parts); }
            }
        };

        store_unless(attrs.skip_store_if(), value, told)
    }
}

/// The call that writes the value that `value` borrows, of the type `ty`, and returns what its `encode_node` does:
/// the offset of its vnode, or an error.
pub(crate) fn encoded(ty: &FieldType, value: &TokenStream) -> TokenStream {
    let data = ty.data();

    quote_spanned! { on_type(ty) => #data::encode_node(#value, __enc) }
}

/// The vnode of an object that holds each of `fields` at its name, whatever their order there.
pub(crate) fn object(mut fields: Vec<(String, Held)>) -> TokenStream {
    if fields.iter().any(|(_, held)| held.needs_writer()) {
        return told(&fields, &quote! { object });
    }

    // As `str` compares them, which is how the bytes of an object hold them.
    fields.sort_unstable_by(|(name, _), (next, _)| name.cmp(next));

    if fields.iter().all(|(_, held)| held.left_out().is_none()) {
        let names = fields.iter().map(|(name, _)| name);
        let vnodes = fields.iter().map(|(_, held)| held.vnode());

        return quote! {
            {
                ::arbordb::data::NodeEncoder::begin(__enc)?;
                let __held = [#(#vnodes),*];

                ::arbordb::data::NodeEncoder::object_named(__enc, &[#(#names),*], &__held)
            }
        };
    }

    let vnodes = fields.iter().map(|(name, held)| {
        let vnode = held.vnode();

        (quote! { (#name, #vnode) }, held.left_out())
    });

    container(vnodes.collect(), &quote! { ("", 0) }, &quote! { object })
}

/// The vnode of a list that holds `elements`, in order.
pub(crate) fn list(elements: Vec<Held>) -> TokenStream {
    if elements.iter().any(Held::needs_writer) {
        let elements: Vec<_> = elements.into_iter().map(|held| (String::new(), held)).collect();

        return told(&elements, &quote! { list });
    }

    let vnodes = elements.iter().map(|held| (held.vnode(), held.left_out()));

    container(vnodes.collect(), &quote! { 0 }, &quote! { list })
}

/// The vnode of a container that holds `parts`, one of which at least only a `Writer` takes:
/// it tells each of them to a `::arbordb::data::Parts`, which its function `made` gives, in their order.
fn told(parts: &[(String, Held)], made: &TokenStream) -> TokenStream {
    let tells = parts.iter().map(|(name, held)| held.told(name));

    quote! {
        {
            let __parts = &mut ::arbordb::data::Parts::#made(__enc);
            #(#tells)*

            ::arbordb::data::Parts::encode(__parts, __enc)?
        }
    }
}

/// The vnode of a container that holds `held`, each as the function `end` of `NodeEncoder`, which writes the container,
/// takes it, with what leaves it out: `vacant` is one that stands for none.
///
/// They stand in an array, which takes no allocation, and where one that is left out makes room for the next.
fn container(
    held: Vec<(TokenStream, Option<(&Path, &TokenStream)>)>,
    vacant: &TokenStream,
    end: &TokenStream,
) -> TokenStream {
    let count = held.len();

    if held.iter().all(|(_, left_out)| left_out.is_none()) {
        let vnodes = held.iter().map(|(vnode, _)| vnode);

        return quote! {
            {
                ::arbordb::data::NodeEncoder::begin(__enc)?;
                let __held = [#(#vnodes),*];

                ::arbordb::data::NodeEncoder::#end(__enc, &__held)
            }
        };
    }

    let puts = held.iter().map(|(vnode, left_out)| {
        let put = quote! {
            __held[__len] = #vnode;
            __len += 1;
        };

        match left_out {
            Some((predicate, value)) => store_unless(Some(predicate), value, put),
            None => put,
        }
    });

    quote! {
        {
            ::arbordb::data::NodeEncoder::begin(__enc)?;
            let mut __held = [#vacant; #count];
            let mut __len = 0;
            #(#puts)*

            ::arbordb::data::NodeEncoder::#end(__enc, &__held[..__len])
        }
    }
}

/// The `encode_node` whose body is `body`.
pub(crate) fn encode_node(body: &TokenStream) -> TokenStream {
    quote! {
        fn encode_node(
            &self,
            __enc: &mut ::arbordb::data::NodeEncoder,
        ) -> ::arbordb::AdbResult<::core::primitive::u32> {
            #body
        }
    }
}
