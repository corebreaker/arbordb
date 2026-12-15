//! A field named in two columns of one `index(...)`: the entries that the later column compares
//! already share the value of the field, which an earlier one compares,
//! so that it would order nothing, and only key each entry by that value again.
//! Most likely a slip, for a column on another field, which the index would then lack.
//! Each column that names the field of an earlier column of its index is refused where it is written,
//! all of them at once, whatever their directions, a raw identifier included;
//! two indexes may each name a field once.

use arbordb::AData;

/// The issue's type: `email`, then `email` again, descending, in a unique index,
/// beside an index of its own on `email` (#100).
#[derive(AData)]
#[arbor(index(name = "by_email", columns(email), unique))]
#[arbor(index(name = "by_email_twice", columns(email, email desc), unique))]
struct Contact {
    email: String,
}

/// A field named twice in one direction, then in the two directions, the descending one first,
/// then once as a raw identifier: each index refuses its second column.
#[derive(AData)]
#[arbor(index(name = "by_team", columns(team, team), unique))]
#[arbor(index(name = "by_team_desc", columns(team desc, team asc)))]
#[arbor(index(name = "by_handle", columns(handle, r#handle)))]
struct Seat {
    team:   String,
    handle: String,
}

/// A composite index that names a field again after another one, then a field named three times:
/// each column after the first one on its field is refused.
#[derive(AData)]
#[arbor(index(name = "by_city_age", columns(city, age, city desc)))]
#[arbor(index(name = "by_age", columns(age, age, age desc)))]
struct Resident {
    city: String,
    age:  i64,
}

fn main() {}
