//! Index columns on the bounds of a range (`period.start`) that the range refuses.
//! A range is stored as an object, whatever its bounds: a column on the whole of it would read `Null` alone.
//! It has no field but its bounds, those of its own type: a `RangeFrom` has no `end`.
//! A bound is read as a field is, and refuses what a field of its type does.
//! Each column is refused at the field that stops it, all of them at once.

use std::ops::{Range, RangeFrom, RangeInclusive, RangeTo};

use arbordb::AData;

/// Columns on a whole range, whichever it is, then on one in an option, and behind a pointer.
#[derive(AData)]
#[arbor(index(name = "by_range", columns(both, inclusive, from, to)))]
#[arbor(index(name = "by_held", columns(maybe, boxed)))]
struct Whole {
    both:      Range<i64>,
    inclusive: RangeInclusive<i64>,
    from:      RangeFrom<i64>,
    to:        RangeTo<i64>,
    maybe:     Option<Range<i64>>,
    boxed:     Box<Range<i64>>,
}

/// A column on a flattened range, whose bounds stand in the object of the struct.
#[derive(AData)]
#[arbor(index(name = "by_flattened", columns(period)))]
struct Flattened {
    #[arbor(flatten)]
    period: Range<i64>,
}

/// Columns on a field that no range has, on a bound that the range lacks,
/// then on what a bound holds: a field of a scalar, and a list.
#[derive(AData)]
#[arbor(index(name = "by_length", columns(period.length)))]
#[arbor(index(name = "by_end", columns(since.end)))]
#[arbor(index(name = "by_start", columns(until.start)))]
#[arbor(index(name = "by_year", columns(period.start.year)))]
#[arbor(index(name = "by_page", columns(pages.start)))]
struct Stay {
    period: Range<i64>,
    since:  RangeFrom<i64>,
    until:  RangeTo<i64>,
    pages:  Range<Vec<i64>>,
}

/// Columns that compile: a bound of each range, whatever holds it, and a bound that is an option.
#[derive(AData)]
#[arbor(index(name = "by_period", columns(period.start, period.end desc)))]
#[arbor(index(name = "by_held", columns(since.start, until.end, nights.end)))]
struct Accepted {
    period: RangeInclusive<Option<i64>>,
    since:  Option<RangeFrom<i64>>,
    until:  Box<RangeTo<i64>>,
    #[arbor(flatten)]
    nights: Range<i64>,
}

fn main() {}
