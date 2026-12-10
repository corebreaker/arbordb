//! An adjacently tagged enum whose `tag` and `content` share a name.

use arbordb::AData;

/// An adjacently tagged enum whose tag and content share a name.
#[derive(AData)]
#[arbor(tag = "t", content = "t")]
enum AdjClash {
    A(i64),
}

fn main() {}
