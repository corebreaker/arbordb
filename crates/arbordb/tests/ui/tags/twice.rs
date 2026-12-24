//! A variant with an alias at a tag that it takes already, as the one it stores or as an earlier alias:
//! the variant loads from it without the alias, which loads nothing else.

use arbordb::AData;

/// Variants with an alias at the tag that each stores, by its identifier or by its `rename`.
#[derive(AData)]
enum Stored {
    #[arbor(alias = "Low")]
    Low,
    #[arbor(alias = "high", rename = "high")]
    High(i64),
}

/// A variant with an alias at the tag that `rename_all` gives it, one at its identifier, which it does not store.
#[derive(AData)]
#[arbor(tag = "kind", rename_all = "snake_case")]
enum Cased {
    #[arbor(alias = "InStock", alias = "in_stock")]
    InStock { count: i64 },
}

/// A variant with an alias given twice, over two `#[arbor(...)]`, and another given three times.
#[derive(AData)]
#[arbor(tag = "t", content = "c")]
enum Repeated {
    #[arbor(alias = "legacy", alias = "old")]
    #[arbor(alias = "legacy")]
    A(i64),
    #[arbor(alias = "b", alias = "b", alias = "b")]
    B(i64),
}

/// A variant with an alias at the tag that it stores, which a variant declared before it takes:
/// each of the two is one of that variant.
#[derive(AData)]
enum Taken {
    #[arbor(alias = "B")]
    A,
    #[arbor(alias = "B")]
    B,
}

fn main() {}
