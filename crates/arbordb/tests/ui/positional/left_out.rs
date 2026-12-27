//! `skip_store_if` on a field of a positional struct that another field stored follows, which would take its position:
//! each is refused where it is written, all those of the struct at once.
//! The last field that the struct stores may have one, whatever follows it that the struct never stores.

use arbordb::AData;

/// Whether `n` is zero.
fn is_zero(n: &i64) -> bool {
    *n == 0
}

/// Two fields left out while they are zero, before another one that the struct stores.
#[derive(AData)]
#[arbor(positional)]
struct Shifting {
    #[arbor(skip_store_if = "is_zero", default)]
    first:  i64,
    #[arbor(default, skip_store_if = "is_zero")]
    second: i64,
    third:  i64,
}

/// A field left out while it is zero, before others that the struct never stores.
#[derive(AData)]
#[arbor(positional)]
struct Accepted {
    id:    i64,
    #[arbor(skip_store_if = "is_zero", default)]
    last:  i64,
    #[arbor(skip)]
    cache: i64,
    #[arbor(skip_store)]
    count: i64,
}

fn main() {
    let _ = is_zero;
}