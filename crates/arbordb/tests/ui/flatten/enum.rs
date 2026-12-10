//! An enum is stored as an object under a tagged representation,
//! but it clears its vnode before it stores a variant, the parent's other fields with it.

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

fn main() {}
