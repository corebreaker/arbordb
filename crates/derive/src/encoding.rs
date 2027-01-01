//! The code of an `AData::encode_node`, which writes the bytes of a value straight away,
//! where the default of the trait has the `store` of the type build the value in memory first.
//!
//! It must write the bytes that the default would (`::arbordb::data::encodes_as_stored`):
//! what a container holds before the container, the elements of a list in order,
//! and the fields of an object in the order of their names, which the derive sorts as it expands ([`object`]).
//!
//! A field that only a `Writer` takes ([`FieldAttrs::needs_writer`]) has no such code.
//! A function of the user's own writes it, and may read or write anywhere in the value;
//! or it is flattened, and the derive does not see at which names its type stores its own fields,
//! which go among those of its parent. So whatever holds such a field keeps the default:
//! a struct, or a variant of an enum, for itself alone.
//!
//! Each vnode here is an expression of type `u32`, its offset, which writes that vnode with all that it holds
//! into the `__enc` of the scope around it, and returns on an error with `?`.

use proc_macro2::TokenStream;
use quote::{quote, quote_spanned};
use syn::Path;

use crate::{attr::FieldAttrs, field_code::store_unless, field_type::FieldType, place::on_type};

/// A vnode that a container holds.
pub(crate) struct Held<'a> {
    /// The expression that writes it, with its name in an object ([`named`](Self::named)).
    vnode:    TokenStream,
    /// What leaves it out of some values (`skip_store_if`), if anything does:
    /// the predicate, and the value that this one takes.
    left_out: Option<(&'a Path, TokenStream)>,
}

impl<'a> Held<'a> {
    /// The vnode of a field, or of an element, of the type `ty`, whose attributes are `attrs`:
    /// that of the value that `value` borrows.
    ///
    /// Only for a field whose [`needs_writer`](FieldAttrs::needs_writer) is `false`:
    /// the `encode_node` of its type writes it, whatever a `store_with` or a `flatten` would ask for.
    pub(crate) fn field(ty: &FieldType, attrs: &'a FieldAttrs, value: TokenStream) -> Self {
        Self {
            vnode:    typed(ty, &value),
            left_out: attrs.skip_store_if().map(|predicate| (predicate, value)),
        }
    }

    /// The same vnode, at `name` in an object: `NodeEncoder::object` takes its offset after that name.
    fn named(self, name: &str) -> Self {
        let vnode = self.vnode;

        Self {
            vnode:    quote! { (#name, #vnode) },
            left_out: self.left_out,
        }
    }
}

impl From<TokenStream> for Held<'_> {
    /// The vnode that the expression writes, which stands in every value.
    fn from(vnode: TokenStream) -> Self {
        Self {
            vnode,
            left_out: None,
        }
    }
}

/// The call that writes the value that `value` borrows, of the type `ty`, and returns what its `encode_node` does:
/// the offset of its vnode, or an error.
pub(crate) fn encoded(ty: &FieldType, value: &TokenStream) -> TokenStream {
    let data = ty.data();

    quote_spanned! { on_type(ty) => #data::encode_node(#value, __enc) }
}

/// The vnode of the value that `value` borrows, of the type `ty`.
pub(crate) fn typed(ty: &FieldType, value: &TokenStream) -> TokenStream {
    let encoded = encoded(ty, value);

    quote_spanned! { on_type(ty) => #encoded? }
}

/// The vnode of a leaf that holds `text`, a name of the definition.
pub(crate) fn text(text: &str) -> TokenStream {
    quote! { ::arbordb::data::NodeEncoder::text(__enc, #text)? }
}

/// The vnode of an object that holds each of `fields` at its name, whatever their order there.
pub(crate) fn object(mut fields: Vec<(String, Held)>) -> TokenStream {
    // As `str` compares them, which is how the bytes of an object hold them.
    fields.sort_unstable_by(|(name, _), (next, _)| name.cmp(next));

    let held = fields.into_iter().map(|(name, held)| held.named(&name));

    container(held.collect(), &quote! { ("", 0) }, &quote! { object })
}

/// The vnode of a list that holds `elements`, in order.
pub(crate) fn list(elements: Vec<Held>) -> TokenStream {
    container(elements, &quote! { 0 }, &quote! { list })
}

/// The vnode of a container that holds `held`, each as the function `end` of `NodeEncoder`, which writes the container,
/// takes it: `vacant` is one that stands for none.
///
/// They stand in an array, which takes no allocation, and where one that is left out makes room for the next.
fn container(held: Vec<Held>, vacant: &TokenStream, end: &TokenStream) -> TokenStream {
    let count = held.len();

    if held.iter().all(|held| held.left_out.is_none()) {
        let vnodes = held.iter().map(|held| &held.vnode);

        return quote! {
            {
                ::arbordb::data::NodeEncoder::begin(__enc)?;
                let __held = [#(#vnodes),*];

                ::arbordb::data::NodeEncoder::#end(__enc, &__held)
            }
        };
    }

    let puts = held.iter().map(|held| {
        let vnode = &held.vnode;
        let put = quote! {
            __held[__len] = #vnode;
            __len += 1;
        };

        match &held.left_out {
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
