//! A field renamed to the name that `rename_all` gives another one.

use arbordb::AData;

/// A field renamed to the name that `rename_all` gives another one.
#[derive(AData)]
#[arbor(rename_all = "camelCase")]
struct Dup {
    foo_bar: i64,
    #[arbor(rename = "fooBar")]
    other:   i64,
}

fn main() {}
