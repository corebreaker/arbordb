//! Two fields that a derived type would write at the same name: a value holds one vnode per name,
//! so `store` would keep one of the two.
//!
//! The derive refuses what it sees (the cases under `tests/ui/names`): two fields of a struct stored at one name,
//! a field of an internally tagged variant stored at the name of the tag, and an adjacent `content` named like the
//! `tag`. It cannot see the fields of a struct flattened beside another field, so the in-memory writer that builds the
//! value refuses a second write at a leaf, and the store then fails and writes nothing.

#![cfg(feature = "derive")]

use arbordb::{data::Scalar, path::VPath, txn::WriteTxn, AData, AdbError, ArborDb, Value};

/// A struct whose flattened field has a field named like one of its own, written after it.
#[derive(AData, Debug, PartialEq)]
struct ShadowAfter {
    a:     i64,
    #[arbor(flatten)]
    inner: Inner,
}

/// A struct whose flattened field has a field named like one of its own, written before it.
#[derive(AData, Debug, PartialEq)]
struct ShadowBefore {
    #[arbor(flatten)]
    inner: Inner,
    a:     i64,
}

/// A struct that two others flatten, whose field `a` they hold too.
#[derive(AData, Debug, PartialEq)]
struct Inner {
    a: i64,
}

/// A struct whose flattened field has an object field named like one of its own scalars.
#[derive(AData, Debug, PartialEq)]
struct ShadowKind {
    a:     i64,
    #[arbor(flatten)]
    inner: Outer,
}

/// A struct with an object field `a`, flattened by `ShadowKind`.
#[derive(AData, Debug, PartialEq)]
struct Outer {
    a: Inner,
}

/// A struct with a nested (not flattened) struct, whose field shares its name with one of the parent's.
#[derive(AData, Debug, PartialEq)]
struct Nested {
    a:     i64,
    inner: Inner,
}

/// An internally tagged enum whose variants hold fields named apart from the tag.
#[derive(AData, Debug, PartialEq)]
#[arbor(tag = "kind")]
enum Internal {
    Named { a: i64 },
    Tuple(i64, i64),
}

/// An adjacently tagged enum whose tag and content are named apart.
#[derive(AData, Debug, PartialEq)]
#[arbor(tag = "t", content = "c")]
enum Adjacent {
    A(i64),
}

/// The value stored at `v` before each refused store, which none may change.
fn before() -> Value {
    Value::Leaf(Scalar::I64(0))
}

/// Asserts that storing `value` at `v` is refused with `refusal`, and leaves what `v` held.
fn assert_refused<T: AData>(w: &WriteTxn, value: &T, refusal: &str) {
    let error = w.store("v", value).unwrap_err();

    assert_eq!(error.to_string(), refusal);
    assert_eq!(w.load_value("v").unwrap(), Some(before()));
}

#[test]
fn a_field_that_a_flattened_struct_shadows_is_refused_when_stored_and_writes_nothing() {
    let db = ArborDb::create_in_memory().unwrap();
    let table = db.open_table("t").unwrap();
    let w = table.write().unwrap();
    w.store_value("v", &before()).unwrap();

    // Whichever of the two fields is written first, the second would replace it: the store fails, naming the vnode.
    let refusal = "vnode 'a' is written twice: a value stores one vnode at each path";
    let after = ShadowAfter {
        a:     1,
        inner: Inner {
            a: 2,
        },
    };
    let before_own = ShadowBefore {
        inner: Inner {
            a: 2,
        },
        a:     1,
    };

    assert_refused(&w, &after, refusal);
    assert_refused(&w, &before_own, refusal);
    assert!(matches!(
        w.store("v", &after),
        Err(AdbError::NodeWrittenTwice(at)) if at == VPath::parse("a").unwrap()
    ));

    // An object where an earlier field placed a scalar would replace it too.
    let kind = ShadowKind {
        a:     1,
        inner: Outer {
            a: Inner {
                a: 2,
            },
        },
    };

    assert_refused(&w, &kind, "unexpected vnode at 'a': expected object, found leaf");
}

#[test]
fn a_field_may_share_its_name_with_a_field_of_a_nested_struct_or_a_tag_with_nothing() {
    let db = ArborDb::create_in_memory().unwrap();
    let table = db.open_table("t").unwrap();
    let w = table.write().unwrap();

    // A nested struct has a vnode of its own, so its field `a` is not its parent's.
    let nested = Nested {
        a:     1,
        inner: Inner {
            a: 2,
        },
    };

    w.store("nested", &nested).unwrap();
    assert_eq!(w.load::<Nested>("nested").unwrap(), Some(nested));

    // A tag beside fields named apart from it keeps both, whatever the variant.
    let named = Internal::Named {
        a: 3,
    };

    for (name, value) in [("named", named), ("tuple", Internal::Tuple(4, 5))] {
        w.store(name, &value).unwrap();
        assert_eq!(w.load::<Internal>(name).unwrap(), Some(value));
    }

    w.store("adjacent", &Adjacent::A(6)).unwrap();
    assert_eq!(w.load::<Adjacent>("adjacent").unwrap(), Some(Adjacent::A(6)));
}

#[test]
fn fields_that_a_derived_type_writes_at_the_same_name_fail_to_compile() {
    trybuild::TestCases::new().compile_fail("tests/ui/names/*.rs");
}
