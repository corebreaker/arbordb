//! An internally tagged tuple variant with an element keyed like the tag, which shares the object of the tag.

use arbordb::AData;

/// An internally tagged enum whose tag is the key of a tuple element.
#[derive(AData)]
#[arbor(tag = "1")]
enum TagClash {
    A(i64, i64),
}

fn main() {}
