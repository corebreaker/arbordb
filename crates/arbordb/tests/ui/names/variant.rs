//! Two fields of a struct variant stored at one name, and, under internal tagging,
//! a field or an element stored at the name of the tag: the payload holds one vnode per name.

use arbordb::AData;

/// Two fields of a variant renamed to one name.
#[derive(AData)]
enum Dup {
    A {
        #[arbor(rename = "x")]
        a: i64,
        #[arbor(rename = "x")]
        b: i64,
    },
}

/// A field of a variant renamed to the name of the tag.
#[derive(AData)]
#[arbor(tag = "kind")]
enum RenamedToTag {
    A {
        #[arbor(rename = "kind")]
        k: i64,
    },
}

/// An element that takes the position named like the tag, once the element before it is skipped.
#[derive(AData)]
#[arbor(tag = "0")]
enum ShiftedToTag {
    A(#[arbor(skip)] i64, i64),
}

fn main() {}
