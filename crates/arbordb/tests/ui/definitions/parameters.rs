//! Parameters that the derive refuses, all of them at once: one with an `#[arbor(...)]`, which would do nothing there,
//! and one with the name of its type, or of an accessor of it, which hides it from the impls.

use std::marker::PhantomData;

use arbordb::AData;

/// Each parameter has an attribute, a known one or not.
#[derive(AData)]
struct Marked<#[arbor(skip)] 'a, #[arbor(default)] T, #[arbor(unknown)] const N: usize> {
    #[arbor(skip)]
    marker: PhantomData<&'a T>,
}

/// The parameter has the name of its type.
#[derive(AData)]
struct Own<Own> {
    value: Own,
}

/// The parameters have the names of the accessors.
#[derive(AData)]
enum Choice<ArborChoice, ArborChoiceMut> {
    First(ArborChoice),
    Second(ArborChoiceMut),
}

/// Stored as another type, whose accessors are its own, it leaves theirs to its parameters, but not its own name.
#[derive(AData)]
#[arbor(from = "i64", into = "i64")]
struct Stored<Stored, ArborStored>(PhantomData<(Stored, ArborStored)>);

/// What else the definition gets wrong is refused with its parameters.
#[derive(AData)]
struct Both<#[arbor(skip)] T> {
    #[arbor(renam = "name")]
    value: T,
}

fn main() {}
