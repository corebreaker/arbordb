//! A field of a struct variant with an alias at the name at which another field of the variant is stored,
//! where one of the two is a field of a struct flattened beside the other, on either side,
//! and, under internal tagging, a flattened struct that holds a field with an alias at the name of the tag.

use arbordb::AData;

/// A struct with a field `count`, which the variants flatten.
#[derive(AData)]
struct Counted {
    count: i64,
}

/// A struct with a field `total`, which loads from the alias `count` where it is missing,
/// and which the variants flatten.
#[derive(AData)]
struct Totaled {
    #[arbor(alias = "count", default)]
    total: i64,
}

/// A struct with a field `label`, which loads from the alias `kind`,
/// and which a variant flattens beside the tag `kind`.
#[derive(AData)]
struct Labeled {
    #[arbor(alias = "kind", default)]
    label: String,
}

/// A field of a variant with an alias at the name of a field of the struct it flattens.
#[derive(AData)]
enum AliasOwn {
    V {
        #[arbor(alias = "count")]
        total: i64,
        #[arbor(flatten)]
        inner: Counted,
    },
}

/// A field of a variant at the name of an alias of a field of the struct it flattens.
#[derive(AData)]
#[arbor(tag = "t", content = "c")]
enum AliasFlattened {
    V {
        count: i64,
        #[arbor(flatten)]
        inner: Totaled,
    },
}

/// Two flattened structs in a variant: a field of the first has an alias at the name of a field of the second.
#[derive(AData)]
#[arbor(untagged)]
enum Both {
    V {
        #[arbor(flatten)]
        totaled: Totaled,
        #[arbor(flatten)]
        counted: Counted,
    },
}

/// A flattened struct with a field whose alias is the name of the tag, beside it.
#[derive(AData)]
#[arbor(tag = "kind")]
enum TagAliased {
    V {
        #[arbor(flatten)]
        inner: Labeled,
    },
}

fn main() {}
