//! A type that `from` / `into` store as another one is left out, whatever that other type:
//! the derive cannot tell whether it merges.

use arbordb::AData;

/// A struct that may be flattened.
#[derive(AData, Clone)]
struct Meta {
    created: i64,
}

/// A struct stored as a `Meta`.
#[derive(AData, Clone)]
#[arbor(from = "Meta", into = "Meta")]
struct Created(i64);

impl From<Meta> for Created {
    fn from(meta: Meta) -> Self {
        Self(meta.created)
    }
}

impl From<Created> for Meta {
    fn from(created: Created) -> Self {
        Self {
            created: created.0,
        }
    }
}

/// A delegated struct flattened after another field.
#[derive(AData)]
struct FlatDelegated {
    name:    String,
    #[arbor(flatten)]
    created: Created,
}

fn main() {}
