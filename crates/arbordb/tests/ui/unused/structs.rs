//! The container attributes that tell the variants of an enum apart, on a struct, which has none:
//! each is refused where it is written, all those of a type at once.

use arbordb::AData;

/// A struct that `tag` and `content` would tag, over two `#[arbor(...)]`.
#[derive(AData)]
#[arbor(tag = "kind", rename_all = "camelCase")]
#[arbor(content = "body")]
struct Tagged {
    user_name: String,
}

/// A struct that `untagged` would store bare, whose load `expecting` would explain.
#[derive(AData)]
#[arbor(untagged, expecting = "a point")]
struct Point {
    x: i64,
    y: i64,
}

fn main() {}
