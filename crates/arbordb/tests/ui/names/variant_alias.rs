//! A field of a struct variant with an alias at the name at which another field of the variant is stored,
//! whatever the representation, or, under internal tagging, at the name of the tag:
//! where the field is missing, it would load the value of the other, or the tag.

use arbordb::AData;

/// A field of an externally tagged variant with an alias at the name of another field of the variant.
#[derive(AData)]
enum External {
    V {
        #[arbor(alias = "count", skip_store_if = "Option::is_none", default)]
        total: Option<i64>,
        count: i64,
    },
}

/// A field of an adjacently tagged variant with an alias at the name to which another field is renamed.
#[derive(AData)]
#[arbor(tag = "t", content = "c")]
enum Adjacent {
    V {
        #[arbor(alias = "n")]
        total: i64,
        #[arbor(rename = "n")]
        count: i64,
    },
}

/// A field of an untagged variant with an alias at the name of another field of the variant.
#[derive(AData)]
#[arbor(untagged)]
enum Untagged {
    V {
        #[arbor(alias = "count")]
        total: i64,
        count: i64,
    },
}

/// A field of an internally tagged variant with an alias at the name of the tag.
#[derive(AData)]
#[arbor(tag = "kind")]
enum Internal {
    V {
        #[arbor(alias = "kind", skip_store_if = "String::is_empty", default)]
        label: String,
    },
}

fn main() {}
