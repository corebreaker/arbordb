//! An enum is stored as an object under a tagged representation,
//! but it clears its vnode before it stores a variant, the parent's other fields with it.
//! So does a `Result`, whatever its variants hold, or a `Bound`: each is stored as an enum is.

use std::ops::{Bound, Range};

use arbordb::AData;

/// An internally tagged enum: its tag and its payload share one object.
#[derive(AData)]
#[arbor(tag = "kind")]
enum Shape {
    Circle { radius: i64 },
}

/// An enum flattened after another field.
#[derive(AData)]
struct FlatEnum {
    name:  String,
    #[arbor(flatten)]
    shape: Shape,
}

/// Those of the standard library, flattened after another field.
#[derive(AData)]
struct FlatStandard {
    name:   String,
    #[arbor(flatten)]
    result: Result<Range<i64>, Range<i64>>,
    #[arbor(flatten)]
    bound:  Bound<Range<i64>>,
}

fn main() {}
