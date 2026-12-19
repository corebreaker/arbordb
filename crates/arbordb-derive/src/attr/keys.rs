//! [`Keys`]: the keys given to one site of `#[arbor(...)]`, which takes each of them once, but those that add to it.

use quote::ToTokens;
use std::collections::BTreeSet;
use syn::{Error, Result as SynResult};

/// The keys given so far to one site of `#[arbor(...)]` — a type, a variant, a field, an element of a tuple variant
/// or an `index(...)` —, so that a key given to it twice fails to compile, pointing at the second, as Serde's does:
/// a parser keeps one value per key, and would keep the last one alone, silently.
/// The site takes each key once, a flag included, but those that add to what it holds:
/// each `alias` of a field or of a variant adds a name to load from, and each `index(...)` of a type an index.
/// An alias of a field must add a name that the field reads nowhere before it (`fields::aliases_apart`).
pub(crate) struct Keys {
    /// The site, as a refusal names it: `type`, `variant`, `field`, `element` or `` `index(...)` ``.
    site:       &'static str,
    /// The keys that the site takes more than once.
    repeatable: &'static [&'static str],
    /// The keys given to the site so far.
    given:      BTreeSet<String>,
}

impl Keys {
    /// No key given yet to `site`, which takes the keys of `repeatable` more than once, and any other once.
    pub(crate) fn new(site: &'static str, repeatable: &'static [&'static str]) -> Self {
        Self {
            site,
            repeatable,
            given: BTreeSet::new(),
        }
    }

    /// Records `key`, as written, given to the site, or refuses it, pointing at it,
    /// if the site already has it and takes it once.
    /// A parser gives it each key before it reads the key's value, so that the second is refused whatever its value;
    /// an unknown key never comes twice, since the parser refuses the first one.
    pub(crate) fn give(&mut self, key: &impl ToTokens) -> SynResult<()> {
        let name = key.to_token_stream().to_string();

        if self.given.contains(&name) && !self.repeatable.contains(&name.as_str()) {
            // no-coverage:start — attribute-validation error (invalid input never compiles)
            return Err(Error::new_spanned(
                key,
                format!(
                    "`{name}` is already given to this {}, which takes it only once",
                    self.site
                ),
            ));
            // no-coverage:stop
        }

        self.given.insert(name);

        Ok(())
    }
}
