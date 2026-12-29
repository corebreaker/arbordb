//! A map is stored as an object, but it loads every field of the object as one of its entries,
//! the parent's other fields included.

use std::collections::BTreeMap;

use arbordb::AData;

/// A map flattened after another field.
#[derive(AData)]
struct FlatMap {
    name:  String,
    #[arbor(flatten)]
    extra: BTreeMap<String, String>,
}

fn main() {}
