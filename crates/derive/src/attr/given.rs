//! [`Given`]: a key that a definition gives to a site of `#[arbor(...)]`, with the place where it writes it.

use std::fmt::Display;

use proc_macro2::TokenStream;
use syn::Error;

/// A key given to a site of `#[arbor(...)]`, where the definition writes it.
pub(super) struct Given<K> {
    /// The key, as the parser of the site knows it.
    key:     K,
    /// The key, as written: a refusal names it, and points at it.
    written: TokenStream,
}

impl<K> Given<K> {
    /// The key `key`, which the definition writes as `written`.
    pub(super) fn new(key: K, written: TokenStream) -> Self {
        Self {
            key,
            written,
        }
    }

    /// The key, as the parser of the site knows it.
    pub(super) fn key(&self) -> &K {
        &self.key
    }

    /// The refusal of the key, pointing at it, whose message is its name, then `reason`: none without a reason.
    pub(super) fn refusal(&self, reason: Option<impl Display>) -> Option<Error> {
        let reason = reason?;

        // no-coverage:start — attribute-validation error (invalid input never compiles)
        let written = &self.written;

        Some(Error::new_spanned(written, format!("`{written}` {reason}")))
        // no-coverage:stop
    }
}
