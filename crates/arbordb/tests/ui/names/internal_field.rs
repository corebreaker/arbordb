//! An internally tagged variant with a field named like the tag, which shares the object of the tag.

use arbordb::AData;

/// An internally tagged enum whose variant has a field named like the tag.
#[derive(AData)]
#[arbor(tag = "kind")]
enum TagClash {
    A { kind: i64 },
}

fn main() {}
