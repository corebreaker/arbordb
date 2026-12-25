//! [`map_idents`]: tokens whose identifiers are replaced, whatever syntax they hold.

use proc_macro2::{Group, Ident, TokenStream, TokenTree};

/// `tokens`, with what `map` makes of each of their identifiers in its place, at any depth.
pub(crate) fn map_idents(tokens: TokenStream, map: &impl Fn(Ident) -> TokenStream) -> TokenStream {
    tokens
        .into_iter()
        .flat_map(|token| match token {
            TokenTree::Group(group) => {
                let mut mapped = Group::new(group.delimiter(), map_idents(group.stream(), map));
                mapped.set_span(group.span());

                TokenStream::from(TokenTree::Group(mapped))
            }
            TokenTree::Ident(ident) => map(ident),
            token => TokenStream::from(token),
        })
        .collect()
}
