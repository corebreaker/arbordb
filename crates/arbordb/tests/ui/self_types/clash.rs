//! A flattened field whose type names its struct, or its enum, as `Self`, and holds a field stored at the name
//! of another field of the object: the two clash as they do beside any flattened field.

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

/// A document with a field named as one of its audit.
#[derive(AData)]
struct Doc {
    created_by: String,
    #[arbor(flatten)]
    audit:      Audit<Self>,
}

/// An event whose variant has a field named as one of its audit.
#[derive(AData)]
enum Event {
    Created {
        created_by: String,
        #[arbor(flatten)]
        audit:      Audit<Self>,
    },
}

fn main() {}
