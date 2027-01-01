//! Fields and elements whose types lack what the derive asks of them: each error points at the type.

use std::marker::PhantomData;

use arbordb::AData;

/// What the argument of a `Cell` owes it.
trait Known {}

/// A type that is `AData` for the arguments that are `Known` alone.
#[derive(AData)]
#[arbor(bound = "T: Known")]
struct Cell<T> {
    id:     i64,
    #[arbor(skip)]
    marker: PhantomData<T>,
}

/// A type that is not `Known`, nor has a default.
struct Opaque;

/// A field that is stored, and one that loads with its default.
#[derive(AData)]
struct Record {
    stored: Cell<Opaque>,
    #[arbor(skip)]
    kept:   Opaque,
}

/// The same, in the variants of an enum.
#[derive(AData)]
#[arbor(untagged)]
enum Choice {
    Element(i64, Cell<Opaque>),
    Kept(#[arbor(skip)] Opaque, i64),
    Field { stored: Cell<Opaque> },
}

/// A variant that holds its element alone, at the name of its tag.
#[derive(AData)]
enum Tagged {
    Alone(Cell<Opaque>),
}

/// The same, beside its tag.
#[derive(AData)]
#[arbor(tag = "tag", content = "content")]
enum Beside {
    Alone(Cell<Opaque>),
}

fn main() {}
