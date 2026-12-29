//! A type stored as another one, which lacks what the derive asks of the two:
//! each error points at the attribute that names the other type.

use std::marker::PhantomData;

use arbordb::AData;

/// What the argument of a `Cell` owes it.
trait Known {}

/// A type that is `AData` for the arguments that are `Known` alone.
#[derive(AData, Clone)]
#[arbor(bound = "T: Known")]
struct Cell<T> {
    id:     i64,
    #[arbor(skip)]
    marker: PhantomData<T>,
}

/// A number that converts neither into a row nor from one, nor is `Clone`, which its `store` asks of it,
/// since a conversion takes its value.
#[derive(AData)]
#[arbor(from = "Row", into = "Row")]
struct Number(i64);

#[derive(AData)]
struct Row {
    id: i64,
}

/// A type whose other one is not `AData`.
#[derive(AData, Clone)]
#[arbor(try_from = "Cell<Opaque>", into = "Cell<Opaque>")]
struct Hidden(i64);

#[derive(Clone)]
struct Opaque;

impl From<Hidden> for Cell<Opaque> {
    fn from(hidden: Hidden) -> Self {
        Self {
            id:     hidden.0,
            marker: PhantomData,
        }
    }
}

impl TryFrom<Cell<Opaque>> for Hidden {
    type Error = String;

    fn try_from(cell: Cell<Opaque>) -> Result<Self, String> {
        Ok(Self(cell.id))
    }
}

fn main() {}
