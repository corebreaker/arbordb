//! A generic packed struct that flattens its type parameter, with a type that holds a field named like its own:
//! the clash is refused once the parameter is known, where the struct is stored with it, and loaded nowhere.

use arbordb::{AData, ArborDb};

/// A packed struct that flattens its type parameter beside a field of its own.
#[derive(AData)]
#[repr(C, packed)]
struct Wrap<T: Copy> {
    created: i64,
    #[arbor(flatten)]
    inner:   T,
}

/// A struct with a field named like that of `Wrap`.
#[derive(AData, Clone, Copy)]
struct Meta {
    created: i64,
}

fn main() {
    let db = ArborDb::create_in_memory().unwrap();
    let table = db.open_table("t").unwrap();
    let w = table.write().unwrap();
    let wrap = Wrap {
        created: 1,
        inner:   Meta {
            created: 2,
        },
    };

    let _ = w.store("w", &wrap);
}
