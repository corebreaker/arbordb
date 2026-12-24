//! Variant-level `#[arbor(...)]` attributes (on an enum variant).

use super::{given::Given, keys::Keys, text::text};
use syn::{meta::ParseNestedMeta, Attribute, LitStr, Result as SynResult};

/// A key of the `#[arbor(...)]` of a variant.
/// The table tells the variants that read it (`table::unused_on_variant`).
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum VariantKey {
    /// `rename = "..."`.
    Rename,
    /// `alias = "..."`.
    Alias,
    /// `other`.
    Other,
}

impl VariantKey {
    /// The key of `meta`, unless a variant takes none of that name.
    fn of(meta: &ParseNestedMeta) -> SynResult<Self> {
        let name = meta.path.get_ident().map(ToString::to_string).unwrap_or_default();

        match name.as_str() {
            "rename" => Ok(Self::Rename),
            "alias" => Ok(Self::Alias),
            "other" => Ok(Self::Other),
            // no-coverage:start — attribute-validation error (invalid input never compiles)
            _ => Err(meta.error("unknown arbor variant attribute")),
            // no-coverage:stop
        }
    }
}

/// Parsed variant attributes.
#[derive(Default)]
pub(crate) struct VariantAttrs {
    /// An explicit stored tag, overriding the container's `rename_all`:
    /// under external tagging, one that a path carries as one name (see `enums::expand`).
    /// No other variant takes it, as its tag or as an alias (see `enums::tags`).
    /// A variant of an untagged enum, which stores no tag, takes none.
    rename:  Option<LitStr>,
    /// Extra tags accepted on load, in declaration order. The stored tag is
    /// always the primary one; aliases are load-only.
    /// Under external tagging, each is one that a path carries as one name (see `enums::expand`).
    /// No other variant takes one of them, as its tag or as an alias,
    /// nor does the variant itself take one twice, or the tag that it stores as one of them (see `enums::tags`).
    /// Neither the `other` variant nor one of an untagged enum takes any.
    aliases: Vec<LitStr>,
    /// Catch-all: an otherwise-unknown tag loads as this (unit) variant.
    other:   bool,
    /// The keys of the attributes above, in declaration order, each where the definition writes it.
    given:   Vec<Given<VariantKey>>,
}

impl VariantAttrs {
    /// Parses the `#[arbor(...)]` attributes attached to a variant.
    /// It takes each key once, but `alias`: one given twice is refused, pointing at the second ([`Keys`]).
    /// Whether one does anything there depends on the variant, and on the tagging of its enum, which the table judges
    /// (`table::unused_on_variant`).
    pub(crate) fn parse(attrs: &[Attribute]) -> SynResult<Self> {
        let mut out = Self::default();
        let mut keys = Keys::new("variant", &[VariantKey::Alias]);

        for attr in attrs {
            if !attr.path().is_ident("arbor") {
                continue;
            }

            attr.parse_nested_meta(|meta| {
                let key = VariantKey::of(&meta)?;
                keys.give(key, &meta.path)?;

                match key {
                    VariantKey::Rename => out.rename = Some(text(&meta)?),
                    VariantKey::Alias => out.aliases.push(text(&meta)?),
                    VariantKey::Other => out.other = true,
                }

                Ok(())
            })?;
        }

        out.given = keys.into_given();

        Ok(out)
    }

    /// The keys given to the variant, in declaration order.
    pub(super) fn given(&self) -> &[Given<VariantKey>] {
        &self.given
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
