//! A key given twice to a field, of a struct or of a struct variant, which takes each of its keys once, but `alias`:
//! the derive kept the last value alone, silently. Each key given again is refused where it is,
//! whether in one attribute or in another, whatever the values, a flag such as `skip` included.
//! Each function that a key names exists: only the repeated key fails to compile.

use arbordb::AData;

/// Stores an `i64` doubled, and halves it on load.
mod doubled {
    use arbordb::{
        access::{Reader, Writer},
        data::AData,
        path::VPath,
        AdbResult,
    };

    pub fn store<W: Writer>(value: &i64, writer: &W, at: &VPath) -> AdbResult<()> {
        AData::store(&(value * 2), writer, at)
    }

    pub fn load<R: Reader>(reader: &R, at: &VPath) -> AdbResult<i64> {
        Ok(<i64 as AData>::load(reader, at)? / 2)
    }
}

/// Stores an `i64` tripled, and divides it by three on load.
mod tripled {
    use arbordb::{
        access::{Reader, Writer},
        data::AData,
        path::VPath,
        AdbResult,
    };

    pub fn store<W: Writer>(value: &i64, writer: &W, at: &VPath) -> AdbResult<()> {
        AData::store(&(value * 3), writer, at)
    }

    pub fn load<R: Reader>(reader: &R, at: &VPath) -> AdbResult<i64> {
        Ok(<i64 as AData>::load(reader, at)? / 3)
    }
}

/// The count that a counter starts at.
fn start() -> u32 {
    1
}

/// A struct that a field flattens.
#[derive(AData)]
struct Audit {
    created: i64,
}

/// `rename` given twice, as the issue's `Contact` did: its field was stored at `email_address`.
#[derive(AData)]
struct Contact {
    #[arbor(rename = "mail", rename = "email_address")]
    email: String,
}

/// `skip_store_if` given in two attributes.
#[derive(AData)]
struct Note {
    #[arbor(skip_store_if = "String::is_empty")]
    #[arbor(skip_store_if = "str::is_empty")]
    text: String,
}

/// `default` given bare, then with a path: one key.
#[derive(AData)]
struct Counter {
    #[arbor(default, default = "start")]
    count: u32,
}

/// `with` given twice.
#[derive(AData)]
struct Stake {
    #[arbor(with = "doubled", with = "tripled")]
    amount: i64,
}

/// `store_with` given twice, beside a `load_with`.
#[derive(AData)]
struct Level {
    #[arbor(store_with = "doubled::store", load_with = "doubled::load", store_with = "tripled::store")]
    value: i64,
}

/// `load_with` given in two attributes.
#[derive(AData)]
struct Rank {
    #[arbor(load_with = "doubled::load")]
    #[arbor(load_with = "tripled::load")]
    value: i64,
}

/// `skip` given twice: a flag, given once too.
#[derive(AData)]
struct Session {
    token: String,
    #[arbor(skip, skip)]
    cache: u32,
}

/// `skip_store` given twice, beside a `default`.
#[derive(AData)]
struct Draft {
    title:   String,
    #[arbor(skip_store, default, skip_store)]
    preview: String,
}

/// `skip_load` given in two attributes.
#[derive(AData)]
struct Upload {
    name: String,
    #[arbor(skip_load)]
    #[arbor(skip_load)]
    size: u64,
}

/// `flatten` given twice.
#[derive(AData)]
struct Account {
    name:  String,
    #[arbor(flatten, flatten)]
    audit: Audit,
}

/// `rename` given twice to a field of a struct variant.
#[derive(AData)]
enum Figure {
    Circle {
        #[arbor(rename = "r", rename = "radius")]
        radius: f64,
    },
}

fn main() {}
