//! [`KebabWord`] — a kebab-case word inside an attribute, such as
//! `nulls-not-distinct`, which Rust tokenizes as identifiers separated by `-`.

use proc_macro2::TokenStream;
use quote::ToTokens;
use syn::{
    ext::IdentExt,
    parse::{Parse, ParseStream},
    Ident,
    Token,
    Result as SynResult,
};

/// A kebab-case word: one or more identifiers (keywords included) joined by `-`.
pub(super) struct KebabWord {
    /// The word, its identifiers joined by `-`.
    word:   String,
    /// The word's tokens, so an error can span all of it.
    tokens: TokenStream,
}

impl KebabWord {
    /// The word, its identifiers joined by `-`.
    pub(super) fn word(&self) -> &str {
        &self.word
    }
}

impl Parse for KebabWord {
    fn parse(input: ParseStream) -> SynResult<Self> {
        let first = input.call(Ident::parse_any)?;
        let mut word = first.to_string();
        let mut tokens = first.into_token_stream();

        while input.peek(Token![-]) {
            let dash = input.parse::<Token![-]>()?;
            let part = input.call(Ident::parse_any)?;

            word.push('-');
            word.push_str(&part.to_string());
            dash.to_tokens(&mut tokens);
            part.to_tokens(&mut tokens);
        }

        Ok(KebabWord {
            word,
            tokens,
        })
    }
}

impl ToTokens for KebabWord {
    fn to_tokens(&self, tokens: &mut TokenStream) {
        tokens.extend(self.tokens.clone());
    }
}
