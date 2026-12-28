//! Collections whose elements have no order: each error points at the type.
//! A hash is not enough, even for a `HashSet`: two sets that hold the same elements are stored alike.

use arbordb::AData;

use std::collections::{BinaryHeap, HashSet};

/// A type that no set has for an element, though it has a hash.
#[derive(AData, PartialEq, Eq, Hash)]
struct Point {
    x: i64,
    y: i64,
}

/// A field of each kind.
#[derive(AData)]
struct Board {
    visited: HashSet<Point>,
    waiting: BinaryHeap<Point>,
}

fn main() {}
