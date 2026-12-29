//! Types that flatten a field which holds them, but cannot be flattened: each is refused, once,
//! by an error that points at the type of the field, rather than by an overflow.

use std::collections::BTreeMap;

use arbordb::AData;

/// The earlier states of a value of `T`, which may flatten them.
#[derive(AData)]
struct History<T> {
    previous: Vec<T>,
}

/// A document that flattens its history, if it has one: an option cannot be flattened, whatever it holds.
#[derive(AData)]
struct Doc {
    title:   String,
    #[arbor(flatten)]
    history: Option<History<Doc>>,
}

/// A page, titled by a value of any type, that flattens a list of pages.
#[derive(AData)]
struct Page<T> {
    title:    T,
    #[arbor(flatten)]
    previous: Vec<Page<T>>,
}

/// An event whose struct variant flattens a map of events.
#[derive(AData)]
enum Event {
    Edited {
        title: String,
        #[arbor(flatten)]
        links: BTreeMap<String, Event>,
    },
}

fn main() {}
