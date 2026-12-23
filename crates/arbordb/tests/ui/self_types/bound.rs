//! A field whose type takes its struct as `Self`, which breaks a bound of that type: each error names the struct,
//! that of its accessors included, where `Self` would be the accessor.

use arbordb::AData;

use std::marker::PhantomData;

/// A type whose values have a label.
trait Labeled {}

/// The label of a value of `T`.
#[derive(AData)]
#[arbor(bound = "T: Labeled")]
struct Label<T> {
    text:    String,
    #[arbor(skip)]
    _marker: PhantomData<fn() -> T>,
}

/// A folder with a label, though it is not `Labeled`.
#[derive(AData)]
struct Folder {
    label: Label<Self>,
}

fn main() {}
