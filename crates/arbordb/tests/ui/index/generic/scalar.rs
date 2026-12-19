//! A generic struct with an index on a field of its type parameter, built with a scalar for that parameter:
//! it builds, and its index finds each value by the scalar that the field holds.

use arbordb::{data::Scalar, AData, ArborDb};

/// A struct with an index on the field of its type parameter.
#[derive(AData, Debug, PartialEq)]
#[arbor(index(name = "by_value", columns(value)))]
struct Tagged<T> {
    label: String,
    value: T,
}

fn main() {
    let db = ArborDb::create_in_memory().unwrap();
    let table = db.open_table("t").unwrap();

    table.create_indexes::<Tagged<i64>>("*").unwrap();

    let w = table.write().unwrap();
    let tagged = Tagged {
        label: String::from("a"),
        value: 7,
    };

    w.store("a", &tagged).unwrap();
    assert_eq!(w.find::<Tagged<i64>>("by_value", &[Scalar::I64(7)]).unwrap(), [tagged]);
}
