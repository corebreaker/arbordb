//! A generic struct that flattens its type parameter, with a type whose fields are named apart from its own:
//! it builds, and stores and loads its value.

use arbordb::{AData, ArborDb};

/// A struct that flattens its type parameter beside a field of its own.
#[derive(AData, Debug, PartialEq)]
struct Wrap<T> {
    name:  String,
    #[arbor(flatten)]
    inner: T,
}

/// A struct whose field is named apart from that of `Wrap`.
#[derive(AData, Debug, PartialEq)]
struct Meta {
    created: i64,
}

fn main() {
    let db = ArborDb::create_in_memory().unwrap();
    let table = db.open_table("t").unwrap();
    let w = table.write().unwrap();
    let wrap = Wrap {
        name:  String::from("n"),
        inner: Meta {
            created: 1,
        },
    };

    w.store("w", &wrap).unwrap();
    assert_eq!(w.load::<Wrap<Meta>>("w").unwrap(), Some(wrap));
}
