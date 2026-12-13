//! A generic struct that flattens its type parameter, with a type that holds fields named like two of its own:
//! each clash is refused once the parameter is known, where the struct is stored or loaded with it,
//! and reported once, though the struct is both stored and loaded.

use arbordb::{AData, ArborDb};

/// A struct that flattens its type parameter beside two fields of its own.
#[derive(AData)]
struct Wrap<T> {
    name:    String,
    created: i64,
    #[arbor(flatten)]
    inner:   T,
}

/// A struct with two fields named like those of `Wrap`.
#[derive(AData)]
struct Named {
    name:    String,
    created: i64,
}

fn main() {
    let db = ArborDb::create_in_memory().unwrap();
    let table = db.open_table("t").unwrap();
    let w = table.write().unwrap();
    let wrap = Wrap {
        name:    String::from("a"),
        created: 1,
        inner:   Named {
            name:    String::from("b"),
            created: 2,
        },
    };

    let _ = w.store("w", &wrap);
    let _ = w.load::<Wrap<Named>>("w");
}
