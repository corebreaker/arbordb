//! A key given twice to a variant, which takes each of its keys once, but `alias`:
//! the derive kept the last value alone, silently. Each key given again is refused where it is,
//! whether in one attribute or in another, a flag such as `other` included.

use arbordb::AData;

/// `rename` given twice in one attribute.
#[derive(AData)]
enum Event {
    #[arbor(rename = "click", rename = "tap")]
    Clicked,
}

/// `rename` given in two attributes, each beside an `alias`, which may repeat.
#[derive(AData)]
enum Command {
    #[arbor(rename = "stop", alias = "halt")]
    #[arbor(alias = "end", rename = "quit")]
    Stop,
}

/// `other` given twice.
#[derive(AData)]
enum Status {
    Active,
    #[arbor(other, other)]
    Unknown,
}

fn main() {}
