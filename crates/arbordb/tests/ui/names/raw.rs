//! A field renamed to the name of a raw identifier beside it: the identifier is stored without its `r#`.

use arbordb::AData;

/// A field renamed to `type`, beside the field `r#type`, stored at `type` too.
#[derive(AData)]
struct Dup {
    #[arbor(rename = "type")]
    kind:   i64,
    r#type: i64,
}

fn main() {}
