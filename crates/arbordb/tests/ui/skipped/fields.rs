//! `#[arbor(...)]` on a field of a struct that `skip` or `skip_store` never stores, nor loads,
//! or that `skip_load` never loads, which the field has no use for:
//! each is refused where it is written, all those of a field at once, one that names no function included.

use arbordb::AData;

/// A field never stored, nor loaded: neither its name nor its predicate is used, and `no_such_fn` is no function.
#[derive(AData)]
struct Account {
    name:     String,
    #[arbor(skip, rename = "sessionCount", skip_store_if = "no_such_fn")]
    sessions: u32,
}

/// A field never stored, nor loaded, with each attribute that a field stored and loaded would use but `with`,
/// over two `#[arbor(...)]`.
#[derive(AData)]
struct Cached {
    #[arbor(skip_store, rename = "c", alias = "old", skip_store_if = "no_such_fn")]
    #[arbor(store_with = "no_such_fn", load_with = "no_such_fn")]
    cache: u32,
}

/// A field never stored, nor loaded, with a module that would store and load it.
#[derive(AData)]
struct Measured {
    #[arbor(skip, with = "no_such_module")]
    temp: f64,
}

/// A field never loaded, with two aliases and a function that would load it.
#[derive(AData)]
struct Seen {
    #[arbor(skip_load, alias = "lastSeen", alias = "seenAt", load_with = "no_such_fn")]
    seen: i64,
}

/// A field never loaded, with a module that would load it, as well as store it.
#[derive(AData)]
struct Audited {
    #[arbor(skip_load, with = "no_such_module")]
    audit: i64,
}

/// A field that `skip_store` leaves out of the load as well, which `skip_load` only repeats:
/// its alias is refused as one that `skip_store` alone makes unused.
#[derive(AData)]
struct Twice {
    #[arbor(skip_store, skip_load, alias = "old")]
    value: i64,
}

fn main() {}
