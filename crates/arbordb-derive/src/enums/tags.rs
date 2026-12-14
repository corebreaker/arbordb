//! [`distinct_tags`]: two variants of an enum may not take one tag, as the tag that one stores or as an alias:
//! the tag that a value holds loads one variant alone.

use super::{repr::EnumRepr, variant::VariantInfo};
use crate::refusal;

use std::iter::once;
use syn::{Error, LitStr, Result as SynResult};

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
    /// if a value so tagged loads another variant, as `claims`, those of every variant, say:
    /// the first variant that takes the tag, but the `other` one: it gets no arm of the match on the tag,
    /// whose catch-all loads it from the tags that no other variant takes.
    fn refusal(&self, claims: &[Self]) -> Option<Error> {
        let loaded = claims
            .iter()
            .find(|first| first.name == self.name && !first.variant.other())
            .filter(|loaded| loaded.variant.ident() != self.variant.ident())?;

        // no-coverage:start — attribute-validation error (invalid input never compiles)
        let taken = match loaded.alias {
            Some(_) => "an alias",
            None => "its tag",
        };
        let (ident, name, loaded) = (self.variant.ident(), &self.name, loaded.variant.ident());

        let (span, message) = match self.alias {
            None => (
                ident.span(),
                format!(
                    "variant `{ident}` is tagged \"{name}\", which variant `{loaded}` takes as {taken}: \
                     a value of `{ident}` would be read as `{loaded}`"
                ),
            ),
            Some(alias) => (
                alias.span(),
                format!(
                    "variant `{ident}` has the alias \"{name}\", which variant `{loaded}` takes as {taken}: \
                     a value tagged \"{name}\" would be read as `{loaded}`, never as `{ident}`"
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
/// A variant may take its own tag as an alias, which loads it as its tag does.
/// An untagged enum stores no tag, and tries each variant on the payload alone.
pub(super) fn distinct_tags(variants: &[VariantInfo], repr: &EnumRepr) -> SynResult<()> {
    if repr.is_untagged() {
        return Ok(());
    }

    let claims: Vec<Claim> = variants.iter().flat_map(Claim::all).collect();
    let refusals = claims.iter().filter_map(|claim| claim.refusal(&claims)).collect();

    refusal::all(refusals)
}
