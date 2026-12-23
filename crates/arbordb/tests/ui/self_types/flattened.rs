//! A flattened option of a struct generic over its parent, named as `Self`: an option cannot be flattened,
//! whatever it holds, and the error names the parent, which the derive checks outside its impls.

use arbordb::AData;

use std::marker::PhantomData;

/// Who created a value of `T`, which flattens it, whatever `T` is.
#[derive(AData)]
#[arbor(bound = "")]
struct Audit<T> {
    created_by: String,
    #[arbor(skip)]
    _marker:    PhantomData<fn() -> T>,
}

/// A document that flattens its audit, if it has one.
#[derive(AData)]
struct Doc {
    title: String,
    #[arbor(flatten)]
    audit: Option<Audit<Self>>,
}

fn main() {}
