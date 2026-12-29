//! The refusals of the derive that are reported at once, each where it points: [`all`] of a list,
//! those of a list of results ([`gather`]), or of two results ([`both`]).
//! They reach the compiler as the code that reports them ([`reported`]);
//! one that the derive cannot tell, since it depends on a type, reaches it as an assertion ([`refused_unless`]).
//!
//! That code stands in the definition, at what it refuses, so as to be reported as an error there,
//! rather than in the code of the derive. It is then read in the edition of the crate of the definition:
//! one of the edition 2015 looks for `::core` at its own root, where `::std` alone stands, whose macros it so calls.

use proc_macro2::{Ident, Span, TokenStream};
use quote::{quote_spanned, ToTokens};
use syn::{Error, Result as SynResult};

use crate::tokens::map_idents;

/// The code that has the compiler report each refusal of `refused`, where it points:
/// that of `syn`, with the `compile_error!` of `::std` in place of that of `::core`.
pub(crate) fn reported(refused: Error) -> TokenStream {
    map_idents(refused.into_compile_error(), &|ident| {
        if ident == "core" {
            Ident::new("std", ident.span()).into_token_stream()
        } else {
            ident.into_token_stream()
        }
    })
}

/// The assertion that refuses the definition with `message`, pointing at `span` in it, unless `accepted`,
/// an expression of type `bool`, holds: one that depends on the types that the definition names,
/// which only a constant can evaluate.
pub(crate) fn refused_unless(accepted: &TokenStream, span: Span, message: &str) -> TokenStream {
    quote_spanned! { span =>
        ::std::assert!(#accepted, "{}", #message);
    }
}

/// Fails with every one of `refusals`, reported at once, each where it points, unless there is none:
/// the derive then reports all that it refuses, where a `?` on each refusal would stop at the first.
pub(crate) fn all(refusals: Vec<Error>) -> SynResult<()> {
    let mut refusals = refusals.into_iter();

    let Some(mut refused) = refusals.next() else {
        return Ok(());
    };

    // no-coverage:start — attribute-validation error (invalid input never compiles)
    refused.extend(refusals);

    Err(refused)
    // no-coverage:stop
}

/// The values of `results`, or the refusals of every one that has some, reported at once,
/// where a `collect` would stop at the first.
pub(crate) fn gather<T>(results: impl IntoIterator<Item = SynResult<T>>) -> SynResult<Vec<T>> {
    let mut values = Vec::new();
    let mut refusals = Vec::new();

    for result in results {
        match result {
            Ok(value) => values.push(value),
            // no-coverage:start — attribute-validation error (invalid input never compiles)
            Err(refused) => refusals.push(refused),
            // no-coverage:stop
        }
    }

    all(refusals)?;

    Ok(values)
}

/// The values of `first` and `second`, or the refusals of each that has some, reported at once,
/// where a `?` on the first would keep back those of the second.
pub(crate) fn both<A, B>(first: SynResult<A>, second: SynResult<B>) -> SynResult<(A, B)> {
    match (first, second) {
        (Ok(first), Ok(second)) => Ok((first, second)),
        // no-coverage:start — attribute-validation error (invalid input never compiles)
        (Err(mut refused), Err(other)) => {
            refused.combine(other);

            Err(refused)
        }
        (Err(refused), Ok(_)) | (Ok(_), Err(refused)) => Err(refused),
        // no-coverage:stop
    }
}

#[cfg(test)]
mod tests {
    use quote::quote;

    use super::*;

    #[test]
    fn a_refusal_calls_the_macros_of_the_crate_that_stands_at_the_root_of_any_edition() {
        let mut refused = Error::new(Span::call_site(), "one");
        refused.combine(Error::new(Span::call_site(), "another"));

        let calls = [
            (reported(refused).to_string(), "compile_error", 2),
            (
                refused_unless(&quote! { true }, Span::call_site(), "one").to_string(),
                "assert",
                1,
            ),
        ];

        for (code, called, count) in calls {
            assert_eq!(code.matches(&format!(":: std :: {called} !")).count(), count, "{code}");
            assert!(!code.contains("core"), "{code}");
        }
    }
}
