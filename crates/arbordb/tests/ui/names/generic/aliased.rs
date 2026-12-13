//! A generic struct and a generic enum that flatten their type parameter, with a type that holds a field
//! at the name of an alias of the struct, one whose alias is the name of a field of the struct, or that of the tag:
//! each clash is refused once the parameter is known, where the type is stored or loaded with it,
//! and reported once, though the type is both stored and loaded.

use arbordb::{AData, ArborDb};

/// A struct that flattens its type parameter beside two fields of its own, one of which loads from an alias.
#[derive(AData)]
struct Wrap<T> {
    count: i64,
    #[arbor(alias = "label", default)]
    total: i64,
    #[arbor(flatten)]
    inner: T,
}

/// An internally tagged enum whose struct variant flattens its type parameter beside the tag.
#[derive(AData)]
#[arbor(tag = "kind")]
enum Tagged<T> {
    V {
        #[arbor(flatten)]
        inner: T,
    },
}

/// A struct with a field at the name of the alias of `Wrap`, and one whose alias is the name of a field of `Wrap`.
#[derive(AData)]
struct Named {
    label: String,
    #[arbor(alias = "count", default)]
    tally: i64,
}

/// A struct with a field whose alias is the name of the tag of `Tagged`.
#[derive(AData)]
struct Sorted {
    #[arbor(alias = "kind", default)]
    sort: String,
}

fn main() {
    let db = ArborDb::create_in_memory().unwrap();
    let table = db.open_table("t").unwrap();
    let w = table.write().unwrap();
    let wrap = Wrap {
        count: 1,
        total: 2,
        inner: Named {
            label: String::from("a"),
            tally: 3,
        },
    };
    let tagged = Tagged::V {
        inner: Sorted {
            sort: String::from("b"),
        },
    };

    let _ = w.store("w", &wrap);
    let _ = w.load::<Wrap<Named>>("w");
    let _ = w.store("t", &tagged);
    let _ = w.load::<Tagged<Sorted>>("t");
}
