//! A field of a struct variant with an alias at a name that it reads before the alias, whatever the representation:
//! the name at which the field is stored, or an alias given to it before.
//! The alias is tried only where nothing stands at that name, so it reads nothing else.

use arbordb::AData;

/// A field of an externally tagged variant with an alias at its identifier, at which it is stored:
/// `rename_all` renames the tags of the variants alone, and leaves their fields at their identifiers.
#[derive(AData)]
#[arbor(rename_all = "camelCase")]
enum External {
    V {
        #[arbor(alias = "user_name")]
        user_name: String,
    },
}

/// A field of an internally tagged variant with an alias at the name to which it is renamed.
#[derive(AData)]
#[arbor(tag = "kind")]
enum Internal {
    V {
        #[arbor(rename = "n", alias = "n")]
        count: i64,
    },
}

/// A field of an adjacently tagged variant with an alias given twice.
#[derive(AData)]
#[arbor(tag = "t", content = "c")]
enum Adjacent {
    V {
        #[arbor(alias = "mail", alias = "mail")]
        email: String,
    },
}

/// A field of an untagged variant with an alias at its identifier, and another with an alias given twice:
/// both are reported.
#[derive(AData)]
#[arbor(untagged)]
enum Untagged {
    V {
        #[arbor(alias = "total", default)]
        total: i64,
        #[arbor(alias = "sum", alias = "sum")]
        count: i64,
    },
}

fn main() {}
