//! Maps whose keys have no name, and collections whose elements have no order: each error points at the type.
//! A hash is not enough, even for a `HashMap` or a `HashSet`: the object of a map names each of its entries,
//! and two sets that hold the same elements are stored alike.

use arbordb::AData;

use std::collections::{BTreeMap, BinaryHeap, HashMap, HashSet};

/// A type that no map has for a key, nor a set for an element, though it has a hash.
#[derive(AData, PartialEq, Eq, Hash)]
struct Point {
    x: i64,
    y: i64,
}

/// A field of each kind.
#[derive(AData)]
struct Board {
    by_point: HashMap<Point, i64>,
    by_level: BTreeMap<f64, i64>,
    visited:  HashSet<Point>,
    waiting:  BinaryHeap<Point>,
}

fn main() {}
