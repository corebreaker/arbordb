//! A positional struct is stored as a list, whose elements have no name at which they would stand in an object.

use arbordb::AData;

/// A struct with named fields, stored as a list.
#[derive(AData)]
#[arbor(positional)]
struct Point {
    x: i64,
    y: i64,
}

/// A positional struct flattened after another field.
#[derive(AData)]
struct FlatPoint {
    name:  String,
    #[arbor(flatten)]
    point: Point,
}

fn main() {}