//! The place in a definition at which the code of the derive stands, where the compiler then reports it ([`placed`]).
//!
//! The derive refuses, with an error of its own, what it can tell from the definition alone.
//! It never sees what the names of the definition stand for: whether the type of a field is `AData`, or has a
//! `Default`, or whether a function that an attribute names takes what the derive passes to it.
//! The compiler alone can tell, and it reports the code that asks for it, which the definition does not hold:
//! at the `#[derive(AData)]`, the error would leave its reader to find the field that it is about.
//! So the derive places that code at the part of the definition that it is about:
//! the type of a field ([`on_type`], [`as_trait`], [`over_type`]), or the path or the type that an attribute gives
//! ([`on`]). What several of its parts ask of one type is then reported once.

use proc_macro2::{Group, Span, TokenStream, TokenTree};
use quote::{quote_spanned, ToTokens};
use syn::{spanned::Spanned, Type};

/// The span of the code that the derive writes for what stands at `span` in the definition:
/// it points there, and keeps the context of the expansion of the derive,
/// by which the compiler and clippy tell that code from the code of its user, and report no lint about it
/// (see `derived_name`).
pub(crate) fn placed(span: Span) -> Span {
    Span::call_site().located_at(span)
}

/// The span of the code that the derive writes about `part`, a path or a type that an attribute gives.
pub(crate) fn on(part: &impl ToTokens) -> Span {
    placed(part.span())
}

/// The span of the code that the derive writes about `ty`, the type of a field, after the type itself.
pub(crate) fn on_type(ty: &Type) -> Span {
    placed(end_span(ty))
}

/// `<implementor as path>`, the trait at `path` as `implementor` implements it:
/// `ty`, the type of a field, or a type that `ty` gives, as its accessor.
/// An error about it underlines the whole of `ty`.
pub(crate) fn as_trait(implementor: &impl ToTokens, path: TokenStream, ty: &Type) -> TokenStream {
    let (start, end) = ends(ty);
    let open = quote_spanned! { placed(start) => < };

    quote_spanned! { placed(end) => #open #implementor as #path> }
}

/// `code`, which asks something of `ty`, the type of a field, without a token of it, from its start to its end:
/// an error about it underlines the whole of `ty`.
pub(crate) fn over_type(code: TokenStream, ty: &Type) -> TokenStream {
    let (start, end) = ends(ty);
    let mut tokens = moved(&code, placed(end)).into_iter();
    let first = tokens.next().map(|mut token| {
        token.set_span(placed(start));

        token
    });

    first.into_iter().chain(tokens).collect()
}

/// The span of the last token of `ty`, which a bound or a path that names `ty` takes,
/// so that an error about the type underlines the whole type, as the same error from either does.
pub(crate) fn end_span(ty: &Type) -> Span {
    ends(ty).1
}

/// The spans of the first token of `ty` and of its last one, which may be the same.
fn ends(ty: &Type) -> (Span, Span) {
    let mut spans = ty.to_token_stream().into_iter().map(|token| token.span());
    let first = spans.next().unwrap_or_else(Span::call_site);

    (first, spans.last().unwrap_or(first))
}

/// `code`, which the derive writes on its own, at `span` ([`placed`]).
pub(crate) fn moved(code: &TokenStream, span: Span) -> TokenStream {
    code.clone()
        .into_iter()
        .map(|token| match token {
            TokenTree::Group(group) => {
                let mut moved = Group::new(group.delimiter(), moved(&group.stream(), span));
                moved.set_span(span);

                TokenTree::Group(moved)
            }
            mut token => {
                token.set_span(span);

                token
            }
        })
        .collect()
}
