//! Functions that do not do what the derive asks of them: each error points at the attribute that gives the function.

use arbordb::AData;

/// A default of another type.
fn text() -> String {
    String::new()
}

/// A predicate that tells no `bool`.
fn rest(n: &i64) -> i64 {
    n % 10
}

/// A type that has no function.
struct Bare;

/// A module that stores, but does not load.
mod halves {
    use arbordb::{access::Writer, path::VPath, AData, AdbResult};

    pub fn store<W: Writer>(n: &i64, writer: &W, at: &VPath) -> AdbResult<()> {
        (n / 2).store(writer, at)
    }
}

#[derive(AData)]
struct Record {
    #[arbor(default = "text")]
    size:   i64,
    #[arbor(skip_store_if = "rest", default)]
    spent:  i64,
    #[arbor(with = "halves")]
    halved: i64,
    #[arbor(skip, default = "Bare::missing")]
    kept:   i64,
}

/// The elements of a variant, whose attributes give such functions too.
#[derive(AData)]
enum Choice {
    Loaded(i64, #[arbor(default = "text")] i64),
    Left(i64, #[arbor(skip, default = "text")] i64),
}

fn main() {}
