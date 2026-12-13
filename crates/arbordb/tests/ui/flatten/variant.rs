//! A field of a struct variant flattened, whose type is a scalar: it is not stored as an object
//! that merges into the variant's payload, but would replace it.

use arbordb::AData;

/// A struct variant that flattens a scalar after another field.
#[derive(AData)]
enum Shape {
    Rect {
        name: String,
        #[arbor(flatten)]
        size: i64,
    },
}

fn main() {}
