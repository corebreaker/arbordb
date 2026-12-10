//! A struct that flattens its type parameter requires the parameter to be `AFlatten`:
//! with a scalar for it, the struct is not `AData`.

use arbordb::AData;

/// A struct flattening its type parameter after another field.
#[derive(AData)]
struct Wrap<T> {
    name:  String,
    #[arbor(flatten)]
    inner: T,
}

/// Requires `T` to be `AData`.
fn stored<T: AData>() {}

fn main() {
    stored::<Wrap<i64>>();
}
