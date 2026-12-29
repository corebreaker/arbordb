//! The type of a field of a struct or of a struct variant, or of an element of a tuple variant,
//! with the code by which the derive names it, built once ([`FieldType`]).
//!
//! The derive sees nothing of a type but its name, so it asks the type itself for all that depends on it:
//! the `store` and the `load` of a field, its getters and the constants of its struct
//! each name its type as `AData`, some nine times in all.
//! That code holds every token of the type, and stands where the type does, from its first token to its last one
//! (`place`): built anew at each use, it took more than a quarter of the time that a plain struct takes to expand.
//! So the type of a field builds it at its first use, and every other one takes it from there.

use std::{cell::OnceCell, iter};

use proc_macro2::{Span, TokenStream};
use quote::{quote, quote_spanned, ToTokens};
use syn::Type;

use crate::place::{as_trait, ends, on_type};

/// The type of a field, or of an element of a tuple variant.
/// As tokens, it is the type as the definition writes it.
pub(crate) struct FieldType<'a> {
    /// The type, as the definition writes it.
    ty:    &'a Type,
    /// The span of its first token.
    start: Span,
    /// The span of its last token, which may be the first one.
    end:   Span,
    /// The type as `AData`, once a use of it has built it ([`data`](Self::data)).
    data:  OnceCell<TokenStream>,
    /// The names that the type declares as `AFlatten`, once a use of them has built it ([`names`](Self::names)).
    names: OnceCell<TokenStream>,
}

impl<'a> FieldType<'a> {
    /// `ty`, the type of a field: finding where it stands goes through its tokens, once for all of its uses.
    pub(crate) fn of(ty: &'a Type) -> Self {
        let (start, end) = ends(ty);

        Self {
            ty,
            start,
            end,
            data: OnceCell::new(),
            names: OnceCell::new(),
        }
    }

    /// The type, as the definition writes it.
    pub(crate) fn syntax(&self) -> &'a Type {
        self.ty
    }

    /// The span of the first token of the type.
    pub(crate) fn start(&self) -> Span {
        self.start
    }

    /// The span of the last token of the type, which a bound or a path that names the type takes,
    /// so that an error about the type underlines the whole type, as the same error from either does.
    pub(crate) fn end(&self) -> Span {
        self.end
    }

    /// `<ty as AData>`, by which the code of the derive names what the type holds as `AData`.
    pub(crate) fn data(&self) -> &TokenStream {
        self.data
            .get_or_init(|| kept(as_trait(self, quote! { ::arbordb::data::AData }, self)))
    }

    /// The names that the type, that of a flattened field, declares in its `AFlatten` impl,
    /// a path that requires the type to be `AFlatten`, wherever the code of the derive holds it.
    /// It takes the span of the type, so that one that is not is reported there, once for all of these places.
    pub(crate) fn names(&self) -> &TokenStream {
        self.names.get_or_init(|| {
            let flatten = as_trait(self, quote! { ::arbordb::data::AFlatten }, self);

            kept(quote_spanned! { on_type(self) => #flatten::NAMES })
        })
    }
}

impl ToTokens for FieldType<'_> {
    fn to_tokens(&self, tokens: &mut TokenStream) {
        self.ty.to_tokens(tokens);
    }
}

/// `code`, in the form that takes the least time to use again and again.
/// A stream keeps back the last tokens that it was given, and hands them to the compiler where it is used:
/// `code` as it was built would hand them over at each use, while a stream collected from others keeps none back.
fn kept(code: TokenStream) -> TokenStream {
    iter::once(code).collect()
}
