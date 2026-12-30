//! A field stored at the name of a field of a struct that is flattened behind a pointer, whatever the pointer,
//! or in a wrapper, and two flattened fields that hold a field stored at one name, one of them behind a pointer.

use std::{borrow::Cow, cmp::Reverse, rc::Rc, sync::Arc};

use arbordb::AData;

/// A struct with a scalar field `created`, which others flatten.
#[derive(AData, Clone)]
struct Meta {
    created: i64,
}

/// A field at the name of that of the struct that a `Box` holds.
#[derive(AData)]
struct Boxed {
    created: i64,
    #[arbor(flatten)]
    meta:    Box<Meta>,
}

/// A field at the name of that of the struct that an `Rc` holds.
#[derive(AData)]
struct Counted {
    created: i64,
    #[arbor(flatten)]
    meta:    Rc<Meta>,
}

/// A field at the name of that of the struct that an `Arc` holds.
#[derive(AData)]
struct Shared {
    created: i64,
    #[arbor(flatten)]
    meta:    Arc<Meta>,
}

/// A field at the name of that of the struct that a `Cow` holds.
#[derive(AData)]
struct Borrowed {
    created: i64,
    #[arbor(flatten)]
    meta:    Cow<'static, Meta>,
}

/// A field at the name of that of the struct that a `Reverse` holds.
#[derive(AData)]
struct Reversed {
    created: i64,
    #[arbor(flatten)]
    meta:    Reverse<Meta>,
}

/// The same struct flattened twice, in place, then behind a pointer.
#[derive(AData)]
struct Both {
    #[arbor(flatten)]
    meta:  Meta,
    #[arbor(flatten)]
    boxed: Box<Meta>,
}

fn main() {}
