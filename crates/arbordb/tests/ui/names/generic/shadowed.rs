//! A generic struct that flattens its type parameter, with a type that holds a field named like one of its own:
//! the clash is refused once the parameter is known, where the struct is stored or loaded with it.

use arbordb::{AData, ArborDb};

/// A struct that flattens its type parameter beside a field of its own.
#[derive(AData)]
struct Wrap<T> {
    name:  String,
    #[arbor(flatten)]
    inner: T,
}

/// A struct with a field named like that of `Wrap`.
#[derive(AData)]
struct Named {
    name: String,
}

fn main() {
    let db = ArborDb::create_in_memory().unwrap();
    let table = db.open_table("t").unwrap();
    let w = table.write().unwrap();
    let wrap = Wrap {
        name:  String::from("a"),
        inner: Named {
            name: String::from("b"),
        },
    };

    let _ = w.store("w", &wrap);
    let _ = w.load::<Wrap<Named>>("w");
}
