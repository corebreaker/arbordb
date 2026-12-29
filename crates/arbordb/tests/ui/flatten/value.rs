//! A value of any shape is stored as what it holds: a scalar, a list or a map,
//! none of which merges into its parent's object.

use arbordb::{AData, Value};

/// A value of any shape flattened after another field.
#[derive(AData)]
struct FlatValue {
    name:  String,
    #[arbor(flatten)]
    extra: Value,
}

fn main() {}
