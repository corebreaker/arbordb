//! `#[arbor(...)]` on a variant of a type stored as another one, or on a field of one of its variants,
//! which the other type, stored and loaded in its place, leaves without effect: each is refused where it is written,
//! a known attribute and an unknown one alike.
//! The type has the conversions that its `from` and `into` name: only its attributes fail to compile.

use arbordb::AData;

/// An enum with a variant of each kind, stored as a code.
#[derive(AData, Clone)]
#[arbor(from = "i64", into = "i64")]
enum Delegated {
    // `nonsense` is no attribute.
    #[arbor(rename = "z", nonsense)]
    Unit,
    #[arbor(other)]
    Other,
    Tuple(#[arbor(skip)] i64, i64),
    Struct {
        #[arbor(alias = "old")]
        field: i64,
    },
}

impl From<i64> for Delegated {
    fn from(code: i64) -> Self {
        match code {
            0 => Self::Unit,
            1 => Self::Tuple(0, 0),
            2 => Self::Struct {
                field: 0,
            },
            _ => Self::Other,
        }
    }
}

impl From<Delegated> for i64 {
    fn from(delegated: Delegated) -> Self {
        match delegated {
            Delegated::Unit => 0,
            Delegated::Tuple(..) => 1,
            Delegated::Struct {
                ..
            } => 2,
            Delegated::Other => 3,
        }
    }
}

fn main() {}
