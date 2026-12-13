//! A key given twice to an `index(...)`, which takes each of its keys once:
//! the derive kept the last value alone, silently, and declared the index under its last name, on its last columns.
//! Each key given again is refused where it is, whatever the values, `unique` given bare or not.

use arbordb::AData;

/// The issue's index: `name` given twice, then `columns`, declared `by_phone` on `phone` alone.
/// The first key given again is refused.
#[derive(AData)]
#[arbor(index(name = "by_email", name = "by_phone", columns(email), columns(phone)))]
struct Contact {
    email: String,
    phone: String,
}

/// `columns` given twice: every column of an index goes in one `columns(...)`.
#[derive(AData)]
#[arbor(index(name = "by_city_age", columns(city), columns(age)))]
struct Resident {
    city: String,
    age:  i64,
}

/// `unique` given with `nulls-not-distinct`, then bare: one key, which the second gave without it.
#[derive(AData)]
#[arbor(index(name = "by_email", columns(email), unique(nulls-not-distinct), unique))]
struct Subscriber {
    email: Option<String>,
}

/// `unique` given twice, bare, to the second of two indexes, each of which takes its own keys once.
#[derive(AData)]
#[arbor(index(name = "by_handle", columns(handle), unique), index(name = "by_team", unique, columns(team), unique))]
struct Seat {
    handle: String,
    team:   String,
}

fn main() {}
