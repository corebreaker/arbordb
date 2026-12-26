//! A generic struct with an index on a field of its type parameter's (`body.id`),
//! built with types that store none for that parameter:
//! each column is refused once the parameter is known, where a table takes the indexes of the struct.
//! The struct builds with a type that stores the field.

use arbordb::{AData, ArborDb};

/// A letter, with an index on a field of what it carries.
#[derive(AData)]
#[arbor(index(name = "by_body", columns(body.id)))]
struct Letter<T> {
    body: T,
}

/// A struct that stores the field.
#[derive(AData)]
struct Order {
    id: String,
}

/// A struct that stores no such field.
#[derive(AData)]
struct Address {
    city: String,
}

/// An enum, of which the derive knows no field, though each of its variants stores one of that name.
#[derive(AData)]
enum Item {
    Book { id: String },
    Record { id: String },
}

fn main() {
    let db = ArborDb::create_in_memory().unwrap();
    let table = db.open_table("t").unwrap();

    let _ = table.create_indexes::<Letter<Order>>("*");
    let _ = table.create_indexes::<Letter<Address>>("*");
    let _ = table.create_indexes::<Letter<Item>>("*");
}
