//! A `default` on the element of a newtype variant under external tagging, which stands at the name of the tag:
//! a value that has the tag has the element, so that the element never loads as its default.

use arbordb::AData;

/// An element with the default of its type, and one with the value of a function, which `no_such_fn` does not name.
#[derive(AData)]
enum Limit {
    Count(#[arbor(default)] i64),
    Size(#[arbor(default = "no_such_fn")] i64),
}

fn main() {}
