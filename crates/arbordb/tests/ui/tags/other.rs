//! The catch-all `other` variant, which loads from the tags that no other variant takes, whatever their order:
//! a value of it, under a tag that another variant takes, would be read as that one,
//! and an alias of it at such a tag would never load it.

use arbordb::AData;

/// The catch-all declared first, under the tag of a variant declared after it, which takes the tag from it.
#[derive(AData)]
enum First {
    #[arbor(other, rename = "low")]
    Unknown,
    #[arbor(rename = "low")]
    Low,
}

/// The catch-all, whose tag another variant takes as an alias.
#[derive(AData)]
#[arbor(tag = "kind")]
enum Caught {
    #[arbor(alias = "Unknown")]
    Low,
    #[arbor(other)]
    Unknown,
}

/// The catch-all, with an alias at the tag of another variant.
#[derive(AData)]
#[arbor(tag = "t", content = "c")]
enum Aliased {
    Low(i64),
    #[arbor(other, alias = "Low")]
    Unknown,
}

fn main() {}
