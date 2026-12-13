//! A key given twice to an element of a tuple variant, which takes each of its keys once:
//! the derive kept the last value alone, silently. Each key given again is refused where it is,
//! whether in one attribute or in another, a flag such as `skip` included.
//! Each function that a key names exists: only the repeated key fails to compile.

use arbordb::AData;

/// The count that a sample defaults to.
fn zero() -> u32 {
    0
}

/// `default` given twice to an element, bare, then with a path.
#[derive(AData)]
enum Reading {
    Sample(i64, #[arbor(default, default = "zero")] u32),
}

/// `skip` given in two attributes.
#[derive(AData)]
enum Pair {
    Both(#[arbor(skip)] #[arbor(skip)] u32, i64),
}

fn main() {}
