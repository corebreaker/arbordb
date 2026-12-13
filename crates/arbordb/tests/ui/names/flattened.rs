//! A field stored at the name of a field of a struct flattened beside it, whatever the kinds of the two,
//! whichever is written first: the value holds one vnode per name, so the two would share it.

use arbordb::AData;

use std::collections::BTreeMap;

/// A struct with a scalar field `a`, which others flatten.
#[derive(AData)]
struct HoldsA {
    a: i64,
}

/// A scalar field, then a flattened struct with a scalar field of the same name.
#[derive(AData)]
struct ScalarFirst {
    a:     i64,
    #[arbor(flatten)]
    inner: HoldsA,
}

/// A flattened struct with a scalar field, then a scalar field of the same name.
#[derive(AData)]
struct FlattenedFirst {
    #[arbor(flatten)]
    inner: HoldsA,
    a:     i64,
}

/// A struct with a struct field `a`, which another flattens.
#[derive(AData)]
struct HoldsStructA {
    a: HoldsA,
}

/// A scalar field, then a flattened struct with a struct field of the same name.
#[derive(AData)]
struct OtherKind {
    a:     i64,
    #[arbor(flatten)]
    inner: HoldsStructA,
}

/// A struct with a list field, which others flatten.
#[derive(AData)]
struct Tagged {
    tags: Vec<i64>,
}

/// A list field, then a flattened struct with a list field of the same name.
#[derive(AData)]
struct TagsFirst {
    tags:  Vec<i64>,
    #[arbor(flatten)]
    inner: Tagged,
}

/// A flattened struct with a list field, then a list field of the same name.
#[derive(AData)]
struct TaggedFirst {
    #[arbor(flatten)]
    inner: Tagged,
    tags:  Vec<i64>,
}

/// A struct with a map field, which another flattens.
#[derive(AData)]
struct Attributed {
    attrs: BTreeMap<String, i64>,
}

/// A map field, then a flattened struct with a map field of the same name.
#[derive(AData)]
struct AttrsFirst {
    attrs: BTreeMap<String, i64>,
    #[arbor(flatten)]
    inner: Attributed,
}

/// A struct with two scalar fields.
#[derive(AData)]
struct Point {
    x: i64,
    y: i64,
}

/// A struct with two other scalar fields.
#[derive(AData)]
struct Size {
    w: i64,
    h: i64,
}

/// A struct with a struct field, which another flattens.
#[derive(AData)]
struct Framed {
    shape: Size,
}

/// A struct field, then a flattened struct with a struct field of the same name, none of whose fields it holds.
#[derive(AData)]
struct PointFirst {
    shape: Point,
    #[arbor(flatten)]
    inner: Framed,
}

/// An enum, which a field of a struct stores beside a flattened struct.
#[derive(AData)]
enum Kind {
    Draft,
    Final(i64),
}

/// A struct with a scalar field `kind`, which others flatten.
#[derive(AData)]
struct Meta {
    kind: i64,
}

/// A flattened struct, then an enum field at the name of one of its fields.
#[derive(AData)]
struct MetaFirst {
    #[arbor(flatten)]
    meta: Meta,
    kind: Kind,
}

/// An enum field, then a flattened struct with a field of the same name.
#[derive(AData)]
struct KindFirst {
    kind: Kind,
    #[arbor(flatten)]
    meta: Meta,
}

/// A field stored only when it holds a value, which a flattened struct shadows all the same.
#[derive(AData)]
struct Sometimes {
    #[arbor(skip_store_if = "Option::is_none")]
    a:     Option<i64>,
    #[arbor(flatten)]
    inner: HoldsA,
}

/// A struct whose field `created_at` is stored as `createdAt`, which another flattens.
#[derive(AData)]
#[arbor(rename_all = "camelCase")]
struct Stamped {
    created_at: i64,
}

/// A field renamed to the name at which a flattened struct stores one of its fields.
#[derive(AData)]
struct Renamed {
    #[arbor(rename = "createdAt")]
    created: i64,
    #[arbor(flatten)]
    stamp:   Stamped,
}

/// Two fields, each at the name of a field of another flattened struct: each clash is reported, not the first alone.
#[derive(AData)]
struct Twice {
    a:      i64,
    tags:   Vec<i64>,
    #[arbor(flatten)]
    holds:  HoldsA,
    #[arbor(flatten)]
    tagged: Tagged,
}

fn main() {}
