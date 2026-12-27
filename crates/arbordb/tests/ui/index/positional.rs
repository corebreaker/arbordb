//! Index columns on a positional struct, or that go through one: each names a field by its identifier,
//! rather than by its position, one that the struct stores, and whose type may be stored as a scalar other than `Null`.
//! A tuple and an array have no field for a column to name.

use arbordb::AData;

/// A sample, stored as a list.
#[derive(AData)]
#[arbor(positional)]
struct Sample {
    ts:    i64,
    #[arbor(skip)]
    cache: i64,
    range: (f64, f64),
}

/// Columns that the definition alone refuses: a slip, and a field that takes no position.
#[derive(AData)]
#[arbor(positional)]
#[arbor(index(name = "by_slip", columns(symbl)))]
#[arbor(index(name = "by_cache", columns(symbol, cache)))]
struct Refused {
    symbol: String,
    #[arbor(skip)]
    cache:  i64,
}

/// Columns that the types of its fields refuse: a list, whatever the type stored as one,
/// a field that the struct below does not store, and one below a tuple or an array.
#[derive(AData)]
#[arbor(positional)]
#[arbor(index(name = "by_sample", columns(last)))]
#[arbor(index(name = "by_pair", columns(pair)))]
#[arbor(index(name = "by_array", columns(array)))]
#[arbor(index(name = "by_range", columns(last.range)))]
#[arbor(index(name = "by_cache", columns(last.cache)))]
#[arbor(index(name = "by_pair_ts", columns(pair.ts)))]
#[arbor(index(name = "by_array_ts", columns(array.ts)))]
#[arbor(index(name = "by_ts", columns(symbol, last.ts desc)))]
struct Trade {
    symbol: String,
    last:   Sample,
    pair:   (i64, Sample),
    array:  [Sample; 2],
}

fn main() {}