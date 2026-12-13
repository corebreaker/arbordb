//! The attributes that name a field, on an element of a tuple variant, which is stored at its position:
//! the element has no name to be renamed to, nor loaded from, and no object of its own to merge into.

use arbordb::AData;

/// A struct that an element would flatten.
#[derive(AData)]
struct Meta {
    created: i64,
}

/// An element renamed.
#[derive(AData)]
enum Renamed {
    A(#[arbor(rename = "x")] i64, i64),
}

/// An element with an alias.
#[derive(AData)]
enum Aliased {
    A(i64, #[arbor(alias = "x")] i64),
}

/// An element flattened.
#[derive(AData)]
#[arbor(tag = "kind")]
enum Flattened {
    A(#[arbor(flatten)] Meta),
}

fn main() {}
