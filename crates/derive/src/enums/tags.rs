//! [`distinct_tags`]: two variants of an enum may not take one tag, as the tag that one stores or as an alias:
//! the tag that a value holds loads one variant alone. Nor may one variant take it twice, which changes nothing.

use std::{iter::once, ptr};

use syn::{Error, LitStr, Result as SynResult};

use super::{repr::EnumRepr, variant::VariantInfo};
use crate::refusal;

/// A tag that a variant takes: a value that holds it loads as the variant, unless another variant takes it too.
struct Claim<'a> {
    /// The variant that takes the tag.
    variant: &'a VariantInfo<'a>,
    /// The tag, as a value holds it.
    name:    String,
    /// The alias of the variant that takes the tag, as written, or none for the tag that the variant stores.
    alias:   Option<&'a LitStr>,
}

impl<'a> Claim<'a> {
    /// The tags that `variant` takes: the one it stores, then each of its aliases, in declaration order.
    fn all(variant: &'a VariantInfo<'a>) -> impl Iterator<Item = Self> {
        let stored = Self {
            variant,
            name: variant.tag().to_string(),
            alias: None,
        };
        let aliases = variant.aliases().iter().map(move |alias| Self {
            variant,
            name: alias.value(),
            alias: Some(alias),
        });

        once(stored).chain(aliases)
    }

    /// The refusal of the claim, pointing at the variant for the tag it stores, else at its alias,
    /// if a value so tagged loads by another one of `claims`, those of every variant:
    /// the first that takes the tag, but one of the `other` variant, which gets no arm of the match on the tag:
    /// the catch-all loads it from the tags that no other variant takes.
    /// One of another variant loads in place of this one, and one of the same variant leaves it nothing to do.
    fn refusal(&self, claims: &[Self]) -> Option<Error> {
        let loaded = claims
            .iter()
            .find(|first| first.name == self.name && !first.variant.other())
            .filter(|loaded| !ptr::eq(*loaded, self))?;

        // no-coverage:start — attribute-validation error (invalid input never compiles)
        let taken = match loaded.alias {
            Some(_) => "an alias",
            None => "its tag",
        };
        let (ident, name, first) = (self.variant.ident(), &self.name, loaded.variant.ident());

        let (span, message) = match (self.alias, loaded.alias) {
            (None, _) => (
                ident.span(),
                format!(
                    "variant `{ident}` is tagged \"{name}\", which variant `{first}` takes as {taken}: \
                     a value of `{ident}` would be read as `{first}`"
                ),
            ),
            (Some(alias), None) if first == ident => (
                alias.span(),
                format!(
                    "variant `{ident}` has the alias \"{name}\", the tag that it stores: \
                     a value so tagged loads as `{ident}` without it, so the alias loads nothing else"
                ),
            ),
            (Some(alias), Some(_)) if first == ident => (
                alias.span(),
                format!(
                    "variant `{ident}` has the alias \"{name}\" twice: \
                     a value so tagged loads as `{ident}` by the first, so the second loads nothing else"
                ),
            ),
            (Some(alias), _) => (
                alias.span(),
                format!(
                    "variant `{ident}` has the alias \"{name}\", which variant `{first}` takes as {taken}: \
                     a value tagged \"{name}\" would be read as `{first}`, never as `{ident}`"
                ),
            ),
        };

        Some(Error::new(span, message))
        // no-coverage:stop
    }
}

/// Rejects a tag that two variants of the enum take, each as the tag it stores or as an alias,
/// all of them at once (see [`Claim::refusal`]), whether a variant stores it by its identifier,
/// a raw one without its `r#`, by its `rename`, or by `rename_all`:
/// the tag that a value holds loads one variant alone, so a value of the other would be read as it,
/// or the alias of the other would never load it.
/// It rejects as well an alias that its own variant takes already, as the tag it stores or as an earlier alias:
/// the variant loads from that tag without it.
/// An untagged enum stores no tag, and tries each variant on the payload alone.
pub(super) fn distinct_tags(variants: &[VariantInfo], repr: &EnumRepr) -> SynResult<()> {
    if repr.is_untagged() {
        return Ok(());
    }

    let claims: Vec<Claim> = variants.iter().flat_map(Claim::all).collect();
    let refusals = claims.iter().filter_map(|claim| claim.refusal(&claims)).collect();

    refusal::all(refusals)
}
