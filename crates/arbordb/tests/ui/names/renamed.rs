//! Two fields renamed to the same stored name: the value holds one vnode per name.

use arbordb::AData;

/// Two fields renamed to the same stored name.
#[derive(AData)]
struct Dup {
    #[arbor(rename = "x")]
    a: i64,
    #[arbor(rename = "x")]
    b: i64,
}

fn main() {}
