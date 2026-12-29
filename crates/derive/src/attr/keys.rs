//! [`Keys`]: the keys given to one site of `#[arbor(...)]`, which takes each of them once, but those that add to it.

use quote::ToTokens;
use syn::{Error, Result as SynResult};

use super::given::Given;

/// The keys given so far to one site of `#[arbor(...)]` — a type, a variant, a field, an element of a tuple variant
/// or an `index(...)` —, so that a key given to it twice fails to compile, pointing at the second, as Serde's does:
/// a parser keeps one value per key, and would keep the last one alone, silently.
/// The site takes each key once, a flag included, but those that add to what it holds:
/// each `alias` of a field or of a variant adds a name to load from, and each `index(...)` of a type an index.
/// An alias must add a name that its field, or its variant, takes nowhere before it
/// (`fields::aliases_apart`, `enums::tags`).
///
/// `K` is a key as the parser of the site knows it: a variant of the enum of its keys, or the key as written.
pub(crate) struct Keys<K: 'static> {
    /// The site, as a refusal names it: `type`, `variant`, `field`, `element` or `` `index(...)` ``.
    site:       &'static str,
    /// The keys that the site takes more than once.
    repeatable: &'static [K],
    /// The keys given to the site so far, in their order.
    given:      Vec<Given<K>>,
}

impl<K: PartialEq> Keys<K> {
    /// No key given yet to `site`, which takes the keys of `repeatable` more than once, and any other once.
    pub(crate) fn new(site: &'static str, repeatable: &'static [K]) -> Self {
        Self {
            site,
            repeatable,
            given: Vec::new(),
        }
    }

    /// Records `key`, given to the site as `written`, or refuses it, pointing at it,
    /// if the site already has it and takes it once.
    /// A parser gives it each key before it reads the key's value, so that the second is refused whatever its value;
    /// an unknown key never comes there, since the parser refuses it first.
    pub(crate) fn give(&mut self, key: K, written: &impl ToTokens) -> SynResult<()> {
        let written = written.to_token_stream();

        if self.given.iter().any(|given| *given.key() == key) && !self.repeatable.contains(&key) {
            // no-coverage:start — attribute-validation error (invalid input never compiles)
            return Err(Error::new_spanned(
                &written,
                format!(
                    "`{written}` is already given to this {}, which takes it only once",
                    self.site
                ),
            ));
            // no-coverage:stop
        }

        self.given.push(Given::new(key, written));

        Ok(())
    }

    /// The keys given to the site, in their order, for the table to judge each of them (`attr::table`).
    pub(super) fn into_given(self) -> Vec<Given<K>> {
        self.given
    }
}
