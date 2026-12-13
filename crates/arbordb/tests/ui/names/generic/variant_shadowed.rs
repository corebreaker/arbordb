//! A generic enum whose struct variant flattens its type parameter beside the tag,
//! with a type that holds a field named like one of the variant's own, and one named like the tag:
//! each clash is refused once the parameter is known, where the enum is stored or loaded with it.

use arbordb::{AData, ArborDb};

/// An internally tagged enum whose struct variant flattens its type parameter beside a field of its own.
#[derive(AData)]
#[arbor(tag = "kind")]
enum Wrap<T> {
    V {
        name:  String,
        #[arbor(flatten)]
        inner: T,
    },
}

/// A struct with a field named like that of `Wrap`'s variant, and one named like its tag.
#[derive(AData)]
struct Named {
    name: String,
    kind: String,
}

fn main() {
    let db = ArborDb::create_in_memory().unwrap();
    let table = db.open_table("t").unwrap();
    let w = table.write().unwrap();
    let wrap = Wrap::V {
        name:  String::from("a"),
        inner: Named {
            name: String::from("b"),
            kind: String::from("c"),
        },
    };

    let _ = w.store("w", &wrap);
    let _ = w.load::<Wrap<Named>>("w");
}
