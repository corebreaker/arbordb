//! A key that a site of `#[arbor(...)]` does not know, a misspelled one, or one of another site,
//! which would do nothing there.

use arbordb::AData;

/// A type with a key misspelled.
#[derive(AData)]
#[arbor(rename_al = "camelCase")]
struct Cased {
    user_name: String,
}

/// A type with a key of a field.
#[derive(AData)]
#[arbor(rename = "account")]
struct Renamed {
    id: i64,
}

/// A field with a key of a type.
#[derive(AData)]
struct Bounded {
    #[arbor(bound = "")]
    id: i64,
}

/// A variant with a key of a field, and another with one of a type.
#[derive(AData)]
enum Skipped {
    #[arbor(skip)]
    Never,
    #[arbor(untagged)]
    Bare(i64),
}

/// An element with a key of a variant.
#[derive(AData)]
enum Caught {
    Any(#[arbor(other)] i64),
}

fn main() {}
