//! Two variants of an enum that take one tag: a value holds one tag, which loads one variant alone,
//! so a value of the other would be read as it, or an alias of the other would never load it.
//! Nor does a variant take one tag twice: an alias at the tag that it stores, or at one that it has already,
//! would load nothing else.
//!
//! The derive refuses them at compile time (the cases under `tests/ui/tags`), under every tagging that stores a tag,
//! whether each variant takes the tag as the one it stores — by its identifier, its `rename` or `rename_all` —
//! or as an alias, the catch-all `other` included, which loads from the tags that no other variant takes.
//! A variant takes the tag it stores, not its identifier: a variant renamed leaves its identifier to another,
//! or takes it back as an alias.

#![cfg(feature = "derive")]

use arbordb::{data::Scalar, AData, ArborDb, Value};

/// A color whose variant `Crimson` was named `Red` by an older version, and keeps that tag,
/// beside a variant `Red` added since, stored as `Scarlet`, which takes nothing from `Crimson`.
/// The alias of `Red` is the spelling that older values hold, and `Blue`, renamed since, takes its identifier as one.
#[derive(AData, Debug, PartialEq)]
enum Color {
    #[arbor(rename = "Red")]
    Crimson,
    #[arbor(rename = "Scarlet", alias = "scarlet")]
    Red,
    #[arbor(rename = "Navy", alias = "Blue")]
    Blue,
}

/// A unit variant as external tagging stores it: an object that holds a `Null` leaf at its tag.
fn tagged(tag: &str) -> Value {
    Value::Node([(String::from(tag), Value::Leaf(Scalar::Null))].into())
}

#[test]
fn a_tag_that_two_variants_take_or_that_one_takes_twice_fails_to_compile() {
    trybuild::TestCases::new().compile_fail("tests/ui/tags/*.rs");
}

#[test]
fn a_variant_takes_the_tag_it_stores_rather_than_its_identifier_and_each_of_its_aliases() {
    let db = ArborDb::create_in_memory().unwrap();
    let table = db.open_table("t").unwrap();
    let w = table.write().unwrap();

    // Each variant is stored under its tag, and loads back as itself: `Red` is tagged `Scarlet`.
    for (name, color, tag) in [
        ("crimson", Color::Crimson, "Red"),
        ("red", Color::Red, "Scarlet"),
        ("blue", Color::Blue, "Navy"),
    ] {
        w.store(name, &color).unwrap();

        assert_eq!(w.load_value(name).unwrap(), Some(tagged(tag)));
        assert_eq!(w.load::<Color>(name).unwrap(), Some(color));
    }

    // A value tagged with an alias of a variant loads as the variant.
    for (alias, color) in [("scarlet", Color::Red), ("Blue", Color::Blue)] {
        w.store_value("older", &tagged(alias)).unwrap();

        assert_eq!(w.load::<Color>("older").unwrap(), Some(color));
    }
}
