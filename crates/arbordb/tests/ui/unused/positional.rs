//! The attributes that a positional struct has no use for, on the struct or on its fields, whose list holds no name:
//! each is refused where it is written, all those of a definition at once.
//! So is `positional` on an enum, whose tuple variants store their elements at their positions without it.

use arbordb::AData;

/// A struct whose fields `rename_all` would rename, and which the attributes of an enum would tag.
#[derive(AData)]
#[arbor(positional, rename_all = "camelCase")]
#[arbor(tag = "kind", content = "body", untagged, expecting = "a sample")]
struct Sample {
    taken_at: i64,
}

/// A struct that `Reading` would flatten.
#[derive(AData)]
struct Audit {
    created: i64,
}

/// A struct whose fields have an attribute each that would name it, or merge it into an object.
#[derive(AData)]
#[arbor(positional)]
struct Reading {
    #[arbor(rename = "ts")]
    taken_at: i64,
    #[arbor(alias = "measure")]
    value:    f64,
    #[arbor(flatten)]
    audit:    Audit,
}

/// An enum with a variant of each form.
#[derive(AData)]
#[arbor(positional)]
enum Shape {
    Dot,
    Pair(i64, i64),
    Rect { w: i64, h: i64 },
}

fn main() {}