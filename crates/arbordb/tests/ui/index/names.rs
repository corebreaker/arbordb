//! Two `index(...)` of a type under one name: a table registers one index per name,
//! so that `create_indexes` would register the first one, then refuse the second,
//! and `ensure_indexes` would take the first one for the second, and leave the second unregistered, unique or not.
//! Each `index(...)` named as an earlier one is refused where its name is written, all of them at once,
//! whatever their definitions, the same one included; a name that differs in case alone is another name.

use arbordb::AData;

/// The issue's type: two indexes named `by_key`, the second one unique (#83).
#[derive(AData)]
#[arbor(index(name = "by_key", columns(email)))]
#[arbor(index(name = "by_key", columns(phone), unique))]
struct Contact {
    email: String,
    phone: String,
}

/// One index declared twice in one attribute, under the same definition.
#[derive(AData)]
#[arbor(index(name = "by_email", columns(email)), index(name = "by_email", columns(email)))]
struct Copied {
    email: String,
}

/// Three indexes of one name, one of them written as a raw string, among indexes of names of their own:
/// the second one and the third one are refused.
#[derive(AData)]
#[arbor(index(name = "by_age", columns(age)))]
#[arbor(index(name = "by_city", columns(city)))]
#[arbor(index(name = r"by_age", columns(age desc)))]
#[arbor(index(name = "By_Age", columns(city, age)))]
#[arbor(index(name = "by_age", columns(city, age), unique))]
struct Resident {
    city: String,
    age:  i64,
}

fn main() {}
