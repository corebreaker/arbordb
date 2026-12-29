//! The `#[arbor(...)]` attributes that each variant of an enum reads.

use syn::{Error, Fields};

use crate::{
    attr::variant::{VariantAttrs, VariantKey as Key},
    enums::Tagging::{self, Adjacent, External, Internal, Untagged},
};

/// The refusals of the attributes `attrs` that do nothing on the variant that holds `payload`,
/// in an enum tagged by `tagging`, each pointing at its key.
pub(crate) fn unused_on_variant(attrs: &VariantAttrs, tagging: Tagging, payload: &Fields) -> Vec<Error> {
    attrs
        .given()
        .iter()
        .filter_map(|given| {
            let unread = unread(*given.key(), tagging, attrs.other(), matches!(payload, Fields::Unit));

            given.refusal(unread.map(|site| format!("does not apply to {site}")))
        })
        .collect()
}

/// The variant, as the refusal of `key` ends, with why the key does nothing there,
/// or none where the expansion reads it: `other` says whether it is the catch-all, and `unit` whether it is a unit one.
fn unread(key: Key, tagging: Tagging, other: bool, unit: bool) -> Option<&'static str> {
    match (key, tagging) {
        // The tag that the variant stores, that of the `other` one included, and those that it loads from.
        (Key::Rename, External | Internal | Adjacent) => None,
        (Key::Alias, External | Internal | Adjacent) if !other => None,
        (Key::Other, External | Internal | Adjacent) if unit => None,

        // no-coverage:start — attribute-validation error (invalid input never compiles)
        (Key::Alias, External | Internal | Adjacent) => {
            Some("the `other` variant, which loads any tag that no other variant takes")
        }
        (Key::Other, External | Internal | Adjacent) => {
            Some("a variant with a payload, which an unknown tag tells nothing about")
        }
        (Key::Rename | Key::Alias | Key::Other, Untagged) => Some("a variant of an untagged enum, which stores no tag"),
        // no-coverage:stop
    }
}
