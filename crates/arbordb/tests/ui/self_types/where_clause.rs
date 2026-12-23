//! A struct whose `where` clause asks of it, named as `Self`, what it lacks: the error names the struct,
//! and points at the clause, once, though each accessor takes the clause too.

use arbordb::AData;

/// A type that a contents page lists.
trait Listed {}

/// A footer, which must be `Listed`, and is not.
#[derive(AData)]
struct Footer
where
    Self: Listed, {
    text: String,
}

fn main() {}
