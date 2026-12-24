//! `#[arbor(...)]` on a field, or on an element of a tuple variant, that repeats what another one there already does,
//! or that another one leaves with nothing to do: each is refused where it is written, all those of a field at once.
//! Those that a flag of the skip family leaves without effect are under `tests/ui/skipped`.

use arbordb::AData;

/// A struct whose fields `skip` leaves out, beside a flag that it implies, in either order.
#[derive(AData)]
struct Skipped {
    id:     i64,
    #[arbor(skip, skip_store)]
    first:  i64,
    #[arbor(skip_load, skip)]
    second: i64,
    #[arbor(skip_load, skip_store, skip)]
    third:  i64,
}

/// A field that `skip_store` leaves out of the load as well, on its own.
#[derive(AData)]
struct Unstored {
    #[arbor(skip_load)]
    #[arbor(skip_store)]
    cache: i64,
}

/// Fields never loaded, which take the default of their type without a bare `default`.
#[derive(AData)]
struct Defaulted {
    #[arbor(skip, default)]
    first:  i64,
    #[arbor(default, skip_store)]
    second: i64,
    #[arbor(skip_load, default)]
    third:  i64,
}

/// The same on the elements of the variants of an enum, a newtype one included.
#[derive(AData)]
enum Element {
    One(#[arbor(skip, default)] i64),
    Two(i64, #[arbor(skip_store, skip_load)] i64),
}

/// Fields whose module stores and loads them, where a function would do either.
#[derive(AData)]
struct Converted {
    #[arbor(with = "no_such_module", store_with = "no_such_fn")]
    stored: i64,
    #[arbor(load_with = "no_such_fn", with = "no_such_module")]
    loaded: i64,
}

/// A struct that `Account` flattens.
#[derive(AData, Default)]
struct Audit {
    created: i64,
}

/// A flattened field, which has no vnode of its own to name, to leave out, to default, or to convert.
#[derive(AData)]
struct Account {
    id:       i64,
    #[arbor(flatten, rename = "log", alias = "history", skip_store_if = "no_such_fn", default)]
    named:    Audit,
    #[arbor(skip, skip_store, skip_load, flatten)]
    left_out: Audit,
    #[arbor(store_with = "no_such_fn", load_with = "no_such_fn", with = "no_such_module", flatten)]
    stored:   Audit,
}

fn main() {}
