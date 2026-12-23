//! The name of the derived type in place of each `Self` that its definition holds.
//!
//! The definition of a type may name the type itself as `Self`, which stands for the type with its parameters:
//! in the type of a field (`children: Vec<Self>`), or in a bound (`T: Owner<Self>`), one of `bound` included.
//! The derive copies both out of the impls of the type, where `Self` would mean something else:
//! onto its accessors, where it is the accessor, and into free constants, where it is no type.
//! So the name of the type takes the place of each `Self` before the derive reads the definition ([`name_self`]):
//! it means the type wherever the derive copies it.
//!
//! The paths that the attributes give (`default = "Self::new"`), and the types of `from`, `into` and `try_from`,
//! keep theirs: the derive writes them in the impls of the type alone.

use crate::generics::Bounds;
use proc_macro2::{Group, Span, TokenStream, TokenTree};
use quote::quote;
use syn::{
    parse_quote,
    visit_mut::{self, VisitMut},
    DeriveInput,
    Item,
    Macro,
    Path,
};

use std::mem;

/// Puts the name of the type that `input` defines, with its parameters, in place of each `Self`
/// in the types of its fields, in the bounds that it declares, and in `bound`, those that its attribute gives.
pub(crate) fn name_self(input: &mut DeriveInput, bound: Option<&mut Bounds>) {
    let ident = &input.ident;
    let (_, parameters, _) = input.generics.split_for_impl();
    let parameters = parameters.as_turbofish();

    let mut naming = Naming {
        name: quote! { #ident #parameters },
    };

    naming.visit_generics_mut(&mut input.generics);
    naming.visit_data_mut(&mut input.data);

    for predicate in bound.into_iter().flatten() {
        naming.visit_where_predicate_mut(predicate);
    }
}

/// Puts the name of a type in place of each `Self` that it visits.
struct Naming {
    /// The name of the type, its parameters after a `::` (`Forest::<T>`), as both a type and an expression take it:
    /// the type of a field may hold a constant, whose expression names the type (`[u8; Self::LEN]`).
    name: TokenStream,
}

impl Naming {
    /// The name of the type in place of a `Self` at `span`, where an error then points,
    /// as it does where the definition names the type: one about the type of a field underlines it whole.
    fn name_at(&self, span: Span) -> TokenStream {
        self.name
            .clone()
            .into_iter()
            .map(|mut token| {
                token.set_span(span);

                token
            })
            .collect()
    }

    /// `tokens`, the input of a macro, with the name of the type in place of each `Self`, at any depth.
    fn name_in(&self, tokens: TokenStream) -> TokenStream {
        tokens
            .into_iter()
            .flat_map(|token| match token {
                TokenTree::Group(group) => {
                    let mut named = Group::new(group.delimiter(), self.name_in(group.stream()));
                    named.set_span(group.span());

                    TokenStream::from(TokenTree::Group(named))
                }
                TokenTree::Ident(ident) if ident == "Self" => self.name_at(ident.span()),
                token => TokenStream::from(token),
            })
            .collect()
    }
}

impl VisitMut for Naming {
    /// A path that starts with `Self` names the type, or an item of it, in a type as in an expression.
    fn visit_path_mut(&mut self, path: &mut Path) {
        if let Some(first) = path.segments.first_mut()
            && first.ident == "Self"
        {
            let name = self.name_at(first.ident.span());

            *first = parse_quote! { #name };
        }

        visit_mut::visit_path_mut(self, path);
    }

    /// An item that the block of a constant declares cannot name the type as `Self`:
    /// there, `Self` is the type of an impl of its own, or the one that it defines.
    fn visit_item_mut(&mut self, _: &mut Item) {}

    /// The input of a macro is tokens, whose syntax only the macro knows: the type of a field
    /// that a macro expands to (`list![Self]`) takes the name of the type from them.
    /// A `Self` that the macro writes on its own stays: the derive never sees what a macro expands to.
    fn visit_macro_mut(&mut self, call: &mut Macro) {
        call.tokens = self.name_in(mem::take(&mut call.tokens));
    }
}
