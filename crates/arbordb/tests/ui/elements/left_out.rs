//! `skip_store_if` on an element that a tuple variant cannot leave out:
//! the element of a newtype variant, which is the variant's payload,
//! or one that another stored element follows, which would take its position.

use arbordb::AData;

/// Whether `n` is zero.
fn is_zero(n: &i64) -> bool {
    *n == 0
}

/// The element of a newtype variant, left out while it is zero.
#[derive(AData)]
enum Newtype {
    A(#[arbor(skip_store_if = "is_zero")] i64),
}

/// An element left out while it is zero, before another element that the variant stores.
#[derive(AData)]
enum Shifting {
    A(#[arbor(skip_store_if = "is_zero", default)] i64, i64),
}

fn main() {
    let _ = is_zero;
}
