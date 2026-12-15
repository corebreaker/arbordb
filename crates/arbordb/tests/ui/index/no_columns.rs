//! An `index(...)` whose `columns()` names no field: the index would key every entity by no value,
//! so that it would order none of them, and a unique one would admit a single entity, whatever its value.
//! Most likely a slip, for the columns that the index would then lack.
//! The index is refused where its empty `columns()` is written, whatever its place among the keys of the index,
//! beside an index with a column too.

use arbordb::AData;

/// A unique index with no column, as the issue built one by hand (#102).
#[derive(AData)]
#[arbor(index(name = "by_nothing", columns(), unique))]
struct Counter {
    n: i64,
}

/// An index whose empty `columns()` comes before its name, beside an index with a column.
#[derive(AData)]
#[arbor(index(name = "by_name", columns(name)))]
#[arbor(index(columns(), name = "by_none"))]
struct Account {
    name: String,
}

fn main() {}
