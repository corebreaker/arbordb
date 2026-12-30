//! A field stored at the name of a bound of a range that is flattened beside it (`start`, `end`),
//! one that loads from an alias at such a name, and two flattened ranges that have the same bound.
//! A range declares the names of the bounds that it has alone.

use std::ops::{Range, RangeFrom, RangeInclusive, RangeTo};

use arbordb::AData;

/// A field at the name of the start of a range.
#[derive(AData)]
struct Started {
    start:  i64,
    #[arbor(flatten)]
    period: Range<i64>,
}

/// A field renamed to the name of the end of a range.
#[derive(AData)]
struct Closed {
    #[arbor(rename = "end")]
    closed: i64,
    #[arbor(flatten)]
    period: RangeTo<i64>,
}

/// A field that would load the end of a range where its own vnode is missing.
#[derive(AData)]
struct Aliased {
    #[arbor(alias = "end")]
    closed: i64,
    #[arbor(flatten)]
    period: RangeInclusive<i64>,
}

/// Two ranges that have an end each.
#[derive(AData)]
struct Twice {
    #[arbor(flatten)]
    first:  Range<i64>,
    #[arbor(flatten)]
    second: RangeTo<i64>,
}

/// Fields that compile: two ranges with no bound in common, then one beside a field at the name of the bound it lacks.
#[derive(AData)]
struct Split {
    #[arbor(flatten)]
    from: RangeFrom<i64>,
    #[arbor(flatten)]
    to:   RangeTo<i64>,
}

/// The second of them.
#[derive(AData)]
struct Open {
    end:  Option<i64>,
    #[arbor(flatten)]
    from: RangeFrom<i64>,
}

fn main() {}
