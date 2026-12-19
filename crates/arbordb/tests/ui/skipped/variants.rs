//! `#[arbor(...)]` on a field of a struct variant, or on an element of a tuple variant,
//! that `skip` or `skip_store` never stores, nor loads, or that `skip_load` never loads, which it has no use for:
//! each is refused where it is written, all those of a field or of an element at once.

use arbordb::AData;

/// A field of a struct variant never stored, nor loaded, with a name and an alias.
#[derive(AData)]
enum Event {
    Login {
        user: String,
        #[arbor(skip, rename = "loggedAt", alias = "time")]
        at:   i64,
    },
}

/// An element of a tuple variant never stored, nor loaded, with a predicate.
#[derive(AData)]
enum Pair {
    Both(i64, #[arbor(skip, skip_store_if = "no_such_fn")] i64),
}

/// An element of a tuple variant never stored, nor loaded, with functions that would store and load it.
#[derive(AData)]
enum Cached {
    Hit(i64, #[arbor(skip_store, store_with = "no_such_fn", load_with = "no_such_fn")] i64),
}

/// An element of a tuple variant never loaded, with a module that would load it, as well as store it.
#[derive(AData)]
enum Kept {
    Stored(i64, #[arbor(skip_load, with = "no_such_module")] i64),
}

fn main() {}
