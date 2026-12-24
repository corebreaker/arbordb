//! A field that `skip` or `skip_store` leaves out of the value is never stored, nor loaded:
//! it loads as its default, as a field that `skip_load` leaves out of the load does.
//!
//! So such a field takes no attribute that it would have no use for:
//! its `rename`, `skip_store_if`, `store_with` or `with` where it is never stored,
//! and its `alias`, `load_with` or `with` where it is never loaded, fail to compile,
//! each where it is written, all those of a field at once (the cases under `tests/ui/skipped`):
//! each would compile and change nothing, though it reads as one that applies,
//! and a path in one would not even have to name a function.
//! A field never loaded still takes the attributes with which it is stored,
//! and any such field a `default` that names a function, which gives the value that it loads as.

#![cfg(feature = "derive")]

use arbordb::{access::Writer, data::Scalar, path::VPath, AData, AdbResult, ArborDb, Value};

/// Whether `n` is zero: the predicate of `skip_store_if`.
fn is_zero(n: &i64) -> bool {
    *n == 0
}

/// Stores a time as its text: the store function of `store_with`.
fn store_as_text<W: Writer>(time: &i64, writer: &W, at: &VPath) -> AdbResult<()> {
    AData::store(&time.to_string(), writer, at)
}

/// The default of a time that is never loaded.
fn never() -> i64 {
    -1
}

/// A session whose `seen` is stored at `seenAt`, as its text, unless it is zero, but never loaded,
/// and whose `cache` and `hits` are never stored, nor loaded: each of the three loads as its default.
#[derive(AData, Debug, PartialEq)]
struct Session {
    user:  String,
    #[arbor(skip_load, rename = "seenAt", default = "never")]
    #[arbor(skip_store_if = "is_zero", store_with = "store_as_text")]
    seen:  i64,
    #[arbor(skip, default = "never")]
    cache: i64,
    #[arbor(skip_store)]
    hits:  u32,
}

/// An object of the given fields.
fn object<const N: usize>(fields: [(&str, Value); N]) -> Value {
    Value::Node(
        fields
            .into_iter()
            .map(|(name, value)| (name.to_string(), value))
            .collect(),
    )
}

#[test]
fn a_field_never_stored_or_never_loaded_takes_the_attributes_that_apply_to_it() {
    let db = ArborDb::create_in_memory().unwrap();
    let table = db.open_table("t").unwrap();
    let w = table.write().unwrap();
    let text = |text: &str| Value::Leaf(Scalar::Str(text.to_string()));

    // `seen` is stored at its name, as its text, `cache` and `hits` are not: each of the three loads as its default.
    let session = Session {
        user:  String::from("Ann"),
        seen:  5,
        cache: 7,
        hits:  9,
    };

    w.store("ann", &session).unwrap();
    assert_eq!(
        w.load_value("ann").unwrap(),
        Some(object([("seenAt", text("5")), ("user", text("Ann"))]))
    );
    assert_eq!(
        w.load::<Session>("ann").unwrap(),
        Some(Session {
            user:  String::from("Ann"),
            seen:  -1,
            cache: -1,
            hits:  0,
        })
    );

    // A time of zero is left out of the value.
    let session = Session {
        seen: 0,
        ..session
    };

    w.store("bob", &session).unwrap();
    assert_eq!(w.load_value("bob").unwrap(), Some(object([("user", text("Ann"))])));
}

#[test]
fn an_attribute_that_a_field_never_stored_or_never_loaded_has_no_use_for_fails_to_compile() {
    trybuild::TestCases::new().compile_fail("tests/ui/skipped/*.rs");
}
