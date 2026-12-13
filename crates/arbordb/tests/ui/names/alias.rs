//! A field with an alias at the name at which another field of its struct is stored, however that name comes:
//! where the field is missing, it would load the value of the other from the object that holds both.

use arbordb::AData;

/// A field that `skip_store_if` leaves out, with an alias at the name of the other field (#87).
#[derive(AData)]
struct Tally {
    #[arbor(alias = "count", skip_store_if = "Option::is_none", default)]
    total: Option<i64>,
    count: i64,
}

/// An alias at the name to which another field is renamed.
#[derive(AData)]
struct Renamed {
    #[arbor(alias = "n")]
    total: i64,
    #[arbor(rename = "n")]
    count: i64,
}

/// An alias at the name that `rename_all` gives another field.
#[derive(AData)]
#[arbor(rename_all = "camelCase")]
struct Cased {
    #[arbor(alias = "itemCount")]
    total:      i64,
    item_count: i64,
}

/// An alias at the name of a raw identifier, which is stored without its `r#`.
#[derive(AData)]
struct Raw {
    #[arbor(alias = "type")]
    kind:   i64,
    r#type: i64,
}

/// An alias at the name of a field that is stored, though never loaded.
#[derive(AData)]
struct Audited {
    #[arbor(alias = "audit")]
    total: i64,
    #[arbor(skip_load)]
    audit: i64,
}

/// A second alias at the name of another field, and two fields with an alias at the name of the other:
/// each is reported, not the first alone.
#[derive(AData)]
struct Crossed {
    #[arbor(alias = "old_a", alias = "b")]
    a: i64,
    #[arbor(alias = "a")]
    b: i64,
}

fn main() {}
