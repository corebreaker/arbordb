//! A generic struct with indexes on fields of its type parameter, built with a struct for that parameter:
//! each column on a field never stored as a scalar is refused once the parameter is known,
//! where a table takes the indexes of the struct, and reported once, though the table both creates and deletes them.
//! The column on a list of the parameter is refused whatever the parameter; the one on a scalar is not.

use arbordb::{AData, ArborDb};

/// A struct with indexes on the field of its type parameter and on a list of it.
#[derive(AData)]
#[arbor(index(name = "by_value", columns(value)))]
#[arbor(index(name = "by_values", columns(label, values)))]
struct Tagged<T> {
    label:  String,
    value:  T,
    values: Vec<T>,
}

/// A struct, stored as an object.
#[derive(AData)]
struct Address {
    city: String,
}

fn main() {
    let db = ArborDb::create_in_memory().unwrap();
    let table = db.open_table("t").unwrap();

    let _ = table.create_indexes::<Tagged<Address>>("*");
    let _ = table.delete_indexes::<Tagged<Address>>();
}
