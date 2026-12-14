//! Two variants of an enum that take one tag: a value holds one tag, which loads one variant alone,
//! so a value of the other would be read as it, or an alias of the other would never load it.
//!
//! The derive refuses them at compile time (the cases under `tests/ui/tags`), under every tagging that stores a tag,
//! whether each variant takes the tag as the one it stores — by its identifier, its `rename` or `rename_all` —
//! or as an alias, the catch-all `other` included, which loads from the tags that no other variant takes.
//! A variant takes the tag it stores, not its identifier: a variant renamed leaves its identifier to another.
//! A variant may take its own tag as an alias, which loads it as its tag does.

#![cfg(feature = "derive")]

use arbordb::{data::Scalar, AData, ArborDb, Value};

/// A color whose variant `Crimson` was named `Red` by an older version, and keeps that tag,
/// beside a variant `Red` added since, stored as `Scarlet`, which takes nothing from `Crimson`.
/// The aliases of `Red` list the spellings that older values hold, its own tag among them.
#[derive(AData, Debug, PartialEq)]
enum Color {
    #[arbor(rename = "Red")]
    Crimson,
    #[arbor(rename = "Scarlet", alias = "scarlet", alias = "Scarlet")]
    Red,
}

/// A unit variant as external tagging stores it: an object that holds a `Null` leaf at its tag.
fn tagged(tag: &str) -> Value {
    Value::Node([(String::from(tag), Value::Leaf(Scalar::Null))].into())
}

#[test]
fn two_variants_that_take_one_tag_fail_to_compile() {
    trybuild::TestCases::new().compile_fail("tests/ui/tags/*.rs");
}

#[test]
fn a_variant_takes_the_tag_it_stores_rather_than_its_identifier_and_may_take_its_own_tag_as_an_alias() {
    let db = ArborDb::create_in_memory().unwrap();
    let table = db.open_table("t").unwrap();
    let w = table.write().unwrap();

    // Each variant is stored under its tag, and loads back as itself: `Red` is tagged `Scarlet`.
    for (name, color, tag) in [("crimson", Color::Crimson, "Red"), ("red", Color::Red, "Scarlet")] {
        w.store(name, &color).unwrap();

        assert_eq!(w.load_value(name).unwrap(), Some(tagged(tag)));
        assert_eq!(w.load::<Color>(name).unwrap(), Some(color));
    }

    // A value tagged with an alias of `Red` loads as `Red`.
    w.store_value("older", &tagged("scarlet")).unwrap();
    assert_eq!(w.load::<Color>("older").unwrap(), Some(Color::Red));
}
