//! A field of a struct variant stored at the name of a field of a struct flattened beside it,
//! two flattened structs that hold a field stored at one name,
//! and, under internal tagging, a flattened struct that holds a field stored at the name of the tag.

use arbordb::AData;

/// A struct with a field `a`, which the variants flatten.
#[derive(AData)]
struct HoldsA {
    a: i64,
}

/// Another struct with a field `a`.
#[derive(AData)]
struct AlsoA {
    a: i64,
    b: i64,
}

/// A struct with a field `kind`, which a variant flattens beside a tag of that name.
#[derive(AData)]
struct HoldsKind {
    kind: i64,
}

/// A field of a variant, then a flattened struct with a field of the same name.
#[derive(AData)]
enum Shadowed {
    V {
        a:     i64,
        #[arbor(flatten)]
        inner: HoldsA,
    },
}

/// Two flattened structs in a variant, each with a field `a`.
#[derive(AData)]
#[arbor(tag = "t", content = "c")]
enum Both {
    V {
        #[arbor(flatten)]
        first:  HoldsA,
        #[arbor(flatten)]
        second: AlsoA,
    },
}

/// A flattened struct with a field named like the tag, beside it.
#[derive(AData)]
#[arbor(tag = "kind")]
enum TagShadowed {
    V {
        #[arbor(flatten)]
        inner: HoldsKind,
    },
}

fn main() {}
