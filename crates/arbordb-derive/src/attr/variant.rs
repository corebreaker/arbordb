//! Variant-level `#[arbor(...)]` attributes (on an enum variant).

use super::keys::Keys;

use syn::{Attribute, LitStr, Result as SynResult};

/// Parsed variant attributes.
#[derive(Default)]
pub(crate) struct VariantAttrs {
    /// An explicit stored tag, overriding the container's `rename_all`:
    /// under external tagging, one that a path carries as one name (see `enums::expand`).
    /// No other variant takes it, as its tag or as an alias, unless the enum is untagged (see `enums::tags`).
    rename:  Option<LitStr>,
    /// Extra tags accepted on load, in declaration order. The stored tag is
    /// always the primary one; aliases are load-only.
    /// Under external tagging, each is one that a path carries as one name (see `enums::expand`).
    /// No other variant takes one of them, as its tag or as an alias, unless the enum is untagged (see `enums::tags`).
    aliases: Vec<LitStr>,
    /// Catch-all: an otherwise-unknown tag loads as this (unit) variant.
    other:   bool,
}

impl VariantAttrs {
    /// Parses the `#[arbor(...)]` attributes attached to a variant.
    /// It takes each key once, but `alias`: one given twice is refused, pointing at the second ([`Keys`]).
    pub(crate) fn parse(attrs: &[Attribute]) -> SynResult<Self> {
        let mut out = Self::default();
        let mut keys = Keys::new("variant", &["alias"]);

        for attr in attrs {
            if !attr.path().is_ident("arbor") {
                continue;
            }

            attr.parse_nested_meta(|meta| {
                keys.give(&meta.path)?;

                if meta.path.is_ident("rename") {
                    out.rename = Some(meta.value()?.parse::<LitStr>()?);

                    return Ok(());
                }

                if meta.path.is_ident("alias") {
                    out.aliases.push(meta.value()?.parse::<LitStr>()?);

                    return Ok(());
                }

                if meta.path.is_ident("other") {
                    out.other = true;

                    return Ok(());
                }

                // no-coverage:start — attribute-validation error (invalid input never compiles)
                Err(meta.error("unknown arbor variant attribute"))
                // no-coverage:stop
            })?;
        }

        Ok(out)
    }

    /// The explicit stored tag (`rename = "..."`), if set.
    pub(crate) fn rename(&self) -> Option<&LitStr> {
        self.rename.as_ref()
    }

    /// Extra tags accepted on load, in declaration order.
    pub(crate) fn aliases(&self) -> &[LitStr] {
        &self.aliases
    }

    /// Whether this is the `#[arbor(other)]` catch-all variant.
    pub(crate) fn other(&self) -> bool {
        self.other
    }
}
