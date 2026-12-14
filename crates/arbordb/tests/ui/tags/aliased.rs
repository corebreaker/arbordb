//! A variant with an alias at a tag that another variant takes, as the tag it stores or as an alias,
//! declared before it or after it: a value so tagged would be read as one of them alone.

use arbordb::AData;

/// A variant whose alias is the tag of a variant declared after it (#86): a value of that one would be read as it.
#[derive(AData)]
enum Aliased {
    #[arbor(alias = "B")]
    A,
    B,
}

/// A variant with an alias at the tag that `rename_all` gives a variant declared before it:
/// a value so tagged is one of that variant, and never loads as its own.
#[derive(AData)]
#[arbor(rename_all = "snake_case")]
enum Migrated {
    InStock(u32),
    #[arbor(alias = "in_stock")]
    Available(u32),
}

/// Two internally tagged variants with one alias, which the first alone loads from, among other aliases.
#[derive(AData)]
#[arbor(tag = "kind")]
enum Shared {
    #[arbor(alias = "legacy")]
    A { x: i64 },
    #[arbor(alias = "old", alias = "legacy")]
    B { x: i64 },
}

/// Two variants, each with an alias at the tag of the other: the first takes both tags,
/// so that the second is reported twice, at the tag it stores and at its alias.
#[derive(AData)]
#[arbor(tag = "t", content = "c")]
enum Crossed {
    #[arbor(alias = "B")]
    A(i64),
    #[arbor(alias = "A")]
    B(i64),
}

fn main() {}
