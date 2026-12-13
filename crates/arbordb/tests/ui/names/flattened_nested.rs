//! A field stored at the name of a field of a struct that a flattened struct flattens in turn,
//! and two flattened structs that hold a field stored at one name, at any depth of either.

use arbordb::AData;

/// A struct with a list field, which another flattens.
#[derive(AData)]
struct Tagged {
    tags: Vec<i64>,
}

/// A struct with a field of its own, which flattens a `Tagged`.
#[derive(AData)]
struct Titled {
    title: String,
    #[arbor(flatten)]
    inner: Tagged,
}

/// A list field, at the name of the list of the struct that its flattened struct flattens in turn.
#[derive(AData)]
struct Deep {
    tags:   Vec<i64>,
    #[arbor(flatten)]
    titled: Titled,
}

/// A struct with a scalar field `created`, which others flatten.
#[derive(AData)]
struct Meta {
    created: i64,
}

/// Another struct with a scalar field `created`.
#[derive(AData)]
struct Audit {
    created: i64,
    by:      String,
}

/// Two flattened structs, each with a field `created`.
#[derive(AData)]
struct Both {
    #[arbor(flatten)]
    meta:  Meta,
    #[arbor(flatten)]
    audit: Audit,
}

/// A struct that flattens a `Meta`, beside a field of its own.
#[derive(AData)]
struct Doc {
    title: String,
    #[arbor(flatten)]
    meta:  Meta,
}

/// Two flattened structs: one holds a field `created` through the struct it flattens in turn, the other its own.
#[derive(AData)]
struct Page {
    #[arbor(flatten)]
    doc:   Doc,
    #[arbor(flatten)]
    audit: Audit,
}

/// A field at the name of a field of the struct it flattens: refused where the struct is defined.
#[derive(AData)]
struct Clashing {
    created: i64,
    #[arbor(flatten)]
    meta:    Meta,
}

/// A struct that flattens a `Clashing`, whose own fields are stored apart from it.
#[derive(AData)]
struct Wrapping {
    name:     String,
    #[arbor(flatten)]
    clashing: Clashing,
}

fn main() {}
