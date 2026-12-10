//! A scalar holds no field to merge: stored at the parent's vnode, it would replace the parent's object.

use arbordb::AData;

/// A scalar flattened before another field.
#[derive(AData)]
struct FlatScalar {
    #[arbor(flatten)]
    inner: i64,
    name:  String,
}

fn main() {}
