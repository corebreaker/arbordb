//! An option stores its `None` as a `Null` leaf, which would replace the parent's object,
//! even when it holds a struct that may be flattened.

use arbordb::AData;

/// A struct that may be flattened.
#[derive(AData)]
struct Meta {
    created: i64,
}

/// Options flattened after another field: of a scalar, and of a struct that may be flattened.
#[derive(AData)]
struct FlatOption {
    name: String,
    #[arbor(flatten)]
    note: Option<String>,
    #[arbor(flatten)]
    meta: Option<Meta>,
}

fn main() {}
