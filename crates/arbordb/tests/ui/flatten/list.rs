//! A list holds no field to merge: stored at the parent's vnode, it would replace the parent's object.

use arbordb::AData;

/// A list flattened after another field.
#[derive(AData)]
struct FlatList {
    name:  String,
    #[arbor(flatten)]
    items: Vec<i64>,
}

fn main() {}
