//! `#[arbor(...)]` on a field of an enum variant.
//!
//! A field of a struct variant takes the attributes of a field of a struct, with the same effect,
//! under each representation of the enum (external, internal, adjacent, untagged):
//! its `rename` and its aliases, the skip family, its default, a custom store or load,
//! and `flatten`, which merges the fields of a struct into the object of the variant's payload.
//! The container's `rename_all` renames the tags of the variants alone.
//!
//! An element of a tuple variant is stored at its position among those that the variant stores:
//! `skip` leaves it out, and the elements after it take its position;
//! a newtype variant whose element is left out is stored as a unit variant.
//! It takes no attribute that names a field (`rename`, `alias`, `flatten`),
//! nor `skip_store_if` where leaving it out would shift another element (the cases under `tests/ui/elements`).
//!
//! Nothing names the elements of a list: a tuple variant loads from none that holds more than it stores,
//! whose last ones it would lose. Under internal tagging, an element stands at a name in the object of the tag,
//! where one that the variant does not know is ignored, as a field is.
//!
//! An untagged struct variant is tried on an object alone, and an untagged tuple variant on a list alone,
//! so that a variant whose fields are all defaulted takes no vnode of another kind;
//! one that misses a field or an element it requires gives way to the next, as does a tuple one on a longer list.
//! Two fields of a variant stored at one name fail to compile, as does an alias at the name of another field
//! (`tests/shared_names.rs`).

#![cfg(feature = "derive")]

use std::{assert_matches, fmt::Debug};

use arbordb::{data::Scalar, txn::WriteTxn, AData, AdbError, ArborDb, Value};

/// A type that is not `AData`, which a skipped field or element may hold all the same.
#[derive(Debug, Default, PartialEq)]
struct Scratch(Vec<u8>);

/// A struct that the struct variants flatten.
#[derive(AData, Debug, Default, PartialEq)]
struct Meta {
    created: i64,
}

/// Stores an `i64` doubled, and loads it halved: the module of `with`.
mod twice {
    use arbordb::{
        access::{Reader, Writer},
        path::VPath,
        AData,
        AdbResult,
    };

    /// Stores `value` doubled.
    pub fn store<W: Writer>(value: &i64, writer: &W, at: &VPath) -> AdbResult<()> {
        (value * 2).store(writer, at)
    }

    /// Loads a value stored doubled.
    pub fn load<R: Reader>(reader: &R, at: &VPath) -> AdbResult<i64> {
        Ok(i64::load(reader, at)? / 2)
    }
}

/// Whether `n` is zero: the predicate of `skip_store_if`.
fn is_zero(n: &i64) -> bool {
    *n == 0
}

/// The default of a field that names a function of its own.
fn seven() -> i64 {
    7
}

/// An externally tagged enum, whose struct variant renames a field, skips one, flattens one,
/// and defaults one, which it also loads from an alias.
#[derive(AData, Debug, PartialEq)]
enum External {
    Rect {
        #[arbor(rename = "width")]
        w:      i64,
        #[arbor(skip)]
        cache:  Scratch,
        #[arbor(flatten)]
        meta:   Meta,
        #[arbor(default, alias = "h")]
        height: i64,
    },
}

/// An internally tagged enum, whose struct variant's fields are those of [`External`]'s.
#[derive(AData, Debug, PartialEq)]
#[arbor(tag = "kind")]
enum Internal {
    Rect {
        #[arbor(rename = "width")]
        w:      i64,
        #[arbor(skip)]
        cache:  Scratch,
        #[arbor(flatten)]
        meta:   Meta,
        #[arbor(default, alias = "h")]
        height: i64,
    },
}

/// An adjacently tagged enum, whose struct variant's fields are those of [`External`]'s.
#[derive(AData, Debug, PartialEq)]
#[arbor(tag = "kind", content = "data")]
enum Adjacent {
    Rect {
        #[arbor(rename = "width")]
        w:      i64,
        #[arbor(skip)]
        cache:  Scratch,
        #[arbor(flatten)]
        meta:   Meta,
        #[arbor(default, alias = "h")]
        height: i64,
    },
}

/// An untagged enum, whose struct variant's fields are those of [`External`]'s.
#[derive(AData, Debug, PartialEq)]
#[arbor(untagged)]
enum Untagged {
    Rect {
        #[arbor(rename = "width")]
        w:      i64,
        #[arbor(skip)]
        cache:  Scratch,
        #[arbor(flatten)]
        meta:   Meta,
        #[arbor(default, alias = "h")]
        height: i64,
    },
}

/// An enum whose struct variant's fields take the rest of the attributes of a field.
#[derive(AData, Debug, PartialEq)]
enum Record {
    Entry {
        #[arbor(skip_store, default = "seven")]
        computed: i64,
        #[arbor(skip_load)]
        audit:    i64,
        #[arbor(skip_store_if = "is_zero", default)]
        sparse:   i64,
        #[arbor(with = "twice")]
        doubled:  i64,
        #[arbor(store_with = "twice::store", load_with = "twice::load")]
        each:     i64,
    },
}

/// An externally tagged enum whose tuple variants skip an element, default one, or store one through `with`.
#[derive(AData, Debug, PartialEq)]
enum TupleExternal {
    Pair(i64, #[arbor(skip)] Scratch, #[arbor(default)] i64),
    Cached(#[arbor(skip)] Scratch),
    Doubled(#[arbor(with = "twice")] i64),
}

/// An internally tagged enum whose tuple variants are those of [`TupleExternal`].
#[derive(AData, Debug, PartialEq)]
#[arbor(tag = "kind")]
enum TupleInternal {
    Pair(i64, #[arbor(skip)] Scratch, #[arbor(default)] i64),
    Cached(#[arbor(skip)] Scratch),
    Doubled(#[arbor(with = "twice")] i64),
}

/// An adjacently tagged enum whose tuple variants are those of [`TupleExternal`].
#[derive(AData, Debug, PartialEq)]
#[arbor(tag = "kind", content = "data")]
enum TupleAdjacent {
    Pair(i64, #[arbor(skip)] Scratch, #[arbor(default)] i64),
    Cached(#[arbor(skip)] Scratch),
    Doubled(#[arbor(with = "twice")] i64),
}

/// An untagged enum whose tuple variants are those of [`TupleExternal`]: a list, a `Null`, and a scalar.
#[derive(AData, Debug, PartialEq)]
#[arbor(untagged)]
enum TupleUntagged {
    Pair(i64, #[arbor(skip)] Scratch, #[arbor(default)] i64),
    Cached(#[arbor(skip)] Scratch),
    Doubled(#[arbor(with = "twice")] i64),
}

/// An enum whose tuple variants take the rest of the attributes that an element takes.
#[derive(AData, Debug, PartialEq)]
enum Elements {
    Kept(i64, #[arbor(skip_load)] i64),
    Tail(i64, #[arbor(skip_store_if = "is_zero", default)] i64),
    Before(
        i64,
        #[arbor(skip_store_if = "is_zero", default)] i64,
        #[arbor(skip)] Scratch,
    ),
    Each(
        #[arbor(store_with = "twice::store", load_with = "twice::load")] i64,
        i64,
    ),
}

/// An untagged enum whose struct variant and tuple variant default every field and element:
/// each is tried on a vnode of its own kind alone, so that neither takes the scalar of the last variant.
#[derive(AData, Debug, PartialEq)]
#[arbor(untagged)]
enum Setting {
    Full {
        #[arbor(default)]
        level: i64,
        #[arbor(default)]
        name:  String,
    },
    Pair(#[arbor(default)] i64, #[arbor(default)] i64),
    Level(i64),
}

/// An untagged enum whose last variant stores its element, but never loads it: it takes whatever is there.
#[derive(AData, Debug, PartialEq)]
#[arbor(untagged)]
enum Anything {
    Num(i64),
    Other(#[arbor(skip_load)] String),
}

/// An untagged enum whose struct variants differ by the field that each requires,
/// and whose tuple variants by the number of their elements.
#[derive(AData, Debug, PartialEq)]
#[arbor(untagged)]
enum Figure {
    Circle { r: i64 },
    Square { side: i64 },
    Triple(i64, i64, i64),
    Pair(i64, i64),
}

/// An untagged enum whose tuple variants differ by the number of elements that they store, the fewest first,
/// though the first one holds more than the second.
#[derive(AData, Debug, PartialEq)]
#[arbor(untagged)]
enum Growing {
    Stamp(i64, #[arbor(skip)] Scratch, #[arbor(skip)] Scratch),
    Pair(i64, i64),
    Triple(i64, i64, i64),
    Many(Vec<i64>),
}

/// An internally tagged enum generic over the struct that its struct variant flattens beside the tag.
#[derive(AData, Debug, PartialEq)]
#[arbor(tag = "kind")]
enum Wrapped<T> {
    Doc {
        title: String,
        #[arbor(flatten)]
        inner: T,
    },
}

/// An internally tagged enum whose struct variants hold a field named like the tag, renamed or skipped:
/// neither is stored at the name of the tag.
#[derive(AData, Debug, PartialEq)]
#[arbor(tag = "kind")]
enum BesideTag {
    Renamed {
        #[arbor(rename = "k")]
        kind: i64,
    },
    Skipped {
        #[arbor(skip)]
        kind: i64,
        n:    i64,
    },
}

/// An internally tagged enum whose tag is the key of the second element of its variant,
/// which the variant never stores: its other element is stored at the key `0`.
#[derive(AData, Debug, PartialEq)]
#[arbor(tag = "1")]
enum Numbered {
    A(i64, #[arbor(skip)] i64),
}

/// An enum whose `rename_all` renames its tags, but not the fields of its struct variant.
#[derive(AData, Debug, PartialEq)]
#[arbor(rename_all = "camelCase")]
enum Casing {
    SomeVariant { some_field: i64 },
}

/// An externally tagged enum whose struct variant's fields are named like the names of the generated code.
#[derive(AData, Debug, PartialEq)]
enum NamesExternal {
    V {
        writer:    i64,
        reader:    i64,
        at:        i64,
        payload:   i64,
        tag:       i64,
        __payload: i64,
    },
}

/// An internally tagged enum whose struct variant's fields are named like the names of the generated code.
#[derive(AData, Debug, PartialEq)]
#[arbor(tag = "kind")]
enum NamesInternal {
    V {
        writer: i64,
        reader: i64,
        at:     i64,
        __tag:  i64,
    },
}

/// An adjacently tagged enum whose struct variant's fields are named like the names of the generated code.
#[derive(AData, Debug, PartialEq)]
#[arbor(tag = "kind", content = "data")]
enum NamesAdjacent {
    V {
        writer:    i64,
        reader:    i64,
        at:        i64,
        __payload: i64,
    },
}

/// An untagged enum whose struct variant's fields are named like the names of the generated code.
#[derive(AData, Debug, PartialEq)]
#[arbor(untagged)]
enum NamesUntagged {
    V {
        writer:   i64,
        reader:   i64,
        at:       i64,
        __field0: i64,
    },
}

/// A scalar leaf.
fn leaf(n: i64) -> Value {
    Value::Leaf(Scalar::I64(n))
}

/// A text leaf.
fn text(text: &str) -> Value {
    Value::Leaf(Scalar::Str(text.to_string()))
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

/// A list of the given elements.
fn list<const N: usize>(elements: [Value; N]) -> Value {
    Value::List(Vec::from(elements))
}

/// `payload`, an object, with the tag `tag` beside its fields, at the name `kind`, as internal tagging stores it.
fn beside_tag(tag: &str, payload: Value) -> Value {
    let Value::Node(mut fields) = payload else {
        panic!("an internally tagged payload is an object");
    };

    fields.insert(String::from("kind"), text(tag));

    Value::Node(fields)
}

/// Asserts that `value` is stored at `at` as `stored`, and loads back as `loaded`.
fn assert_stored<T: AData + Debug + PartialEq>(w: &WriteTxn, at: &str, value: &T, stored: Value, loaded: T) {
    w.store(at, value).unwrap();

    assert_eq!(w.load_value(at).unwrap(), Some(stored), "{at}");
    assert_eq!(w.load::<T>(at).unwrap(), Some(loaded), "{at}");
}

/// Asserts that `T` loads `loaded` from `stored`, a value laid out by another writer.
fn assert_loads<T: AData + Debug + PartialEq>(w: &WriteTxn, stored: &Value, loaded: T) {
    w.store_value("written", stored).unwrap();

    assert_eq!(w.load::<T>("written").unwrap(), Some(loaded), "{stored:?}");
}

/// The payload of a `Rect` of width 3, created at 1, with the height 4 at `height`:
/// its width at the name its field is renamed to, the field of its flattened `Meta` beside it, and no cache.
fn rect_payload(height: Option<&str>) -> Value {
    let mut payload = object([("width", leaf(3)), ("created", leaf(1))]);

    if let (Value::Node(fields), Some(height)) = (&mut payload, height) {
        fields.insert(height.to_string(), leaf(4));
    }

    payload
}

#[test]
fn a_field_of_a_struct_variant_is_stored_as_its_attributes_direct_under_each_representation() {
    let db = ArborDb::create_in_memory().unwrap();
    let table = db.open_table("t").unwrap();
    let w = table.write().unwrap();
    let payload = || rect_payload(Some("height"));
    let meta = || Meta {
        created: 1,
    };

    // The width at its new name, the field of `Meta` merged into the payload, the cache left out, then defaulted.
    assert_stored(
        &w,
        "external",
        &External::Rect {
            w:      3,
            cache:  Scratch(vec![9]),
            meta:   meta(),
            height: 4,
        },
        object([("Rect", payload())]),
        External::Rect {
            w:      3,
            cache:  Scratch::default(),
            meta:   meta(),
            height: 4,
        },
    );

    // The payload shares the object of the tag.
    assert_stored(
        &w,
        "internal",
        &Internal::Rect {
            w:      3,
            cache:  Scratch(vec![9]),
            meta:   meta(),
            height: 4,
        },
        beside_tag("Rect", payload()),
        Internal::Rect {
            w:      3,
            cache:  Scratch::default(),
            meta:   meta(),
            height: 4,
        },
    );

    assert_stored(
        &w,
        "adjacent",
        &Adjacent::Rect {
            w:      3,
            cache:  Scratch(vec![9]),
            meta:   meta(),
            height: 4,
        },
        object([("kind", text("Rect")), ("data", payload())]),
        Adjacent::Rect {
            w:      3,
            cache:  Scratch::default(),
            meta:   meta(),
            height: 4,
        },
    );

    assert_stored(
        &w,
        "untagged",
        &Untagged::Rect {
            w:      3,
            cache:  Scratch(vec![9]),
            meta:   meta(),
            height: 4,
        },
        payload(),
        Untagged::Rect {
            w:      3,
            cache:  Scratch::default(),
            meta:   meta(),
            height: 4,
        },
    );
}

#[test]
fn a_field_of_a_struct_variant_loads_from_its_alias_or_its_default_under_each_representation() {
    let db = ArborDb::create_in_memory().unwrap();
    let table = db.open_table("t").unwrap();
    let w = table.write().unwrap();

    // The height at its alias `h`, then at neither of its names: its default fills it in.
    for (height, loaded) in [(Some("h"), 4), (None, 0)] {
        let payload = || rect_payload(height);
        let meta = || Meta {
            created: 1,
        };

        assert_loads(
            &w,
            &object([("Rect", payload())]),
            External::Rect {
                w:      3,
                cache:  Scratch::default(),
                meta:   meta(),
                height: loaded,
            },
        );
        assert_loads(
            &w,
            &beside_tag("Rect", payload()),
            Internal::Rect {
                w:      3,
                cache:  Scratch::default(),
                meta:   meta(),
                height: loaded,
            },
        );
        assert_loads(
            &w,
            &object([("kind", text("Rect")), ("data", payload())]),
            Adjacent::Rect {
                w:      3,
                cache:  Scratch::default(),
                meta:   meta(),
                height: loaded,
            },
        );
        assert_loads(
            &w,
            &payload(),
            Untagged::Rect {
                w:      3,
                cache:  Scratch::default(),
                meta:   meta(),
                height: loaded,
            },
        );
    }

    // The primary name wins over the alias.
    let both = object([
        ("width", leaf(3)),
        ("created", leaf(1)),
        ("height", leaf(4)),
        ("h", leaf(5)),
    ]);

    assert_loads(
        &w,
        &both,
        Untagged::Rect {
            w:      3,
            cache:  Scratch::default(),
            meta:   Meta {
                created: 1,
            },
            height: 4,
        },
    );
}

#[test]
fn the_skip_family_and_custom_functions_apply_to_a_field_of_a_struct_variant() {
    let db = ArborDb::create_in_memory().unwrap();
    let table = db.open_table("t").unwrap();
    let w = table.write().unwrap();

    // `computed` is never stored, `audit` never loaded, `sparse` left out while zero,
    // and `doubled` and `each` stored through their own functions.
    for (sparse, stored) in [(0, None), (5, Some(leaf(5)))] {
        let mut payload = object([("audit", leaf(2)), ("doubled", leaf(6)), ("each", leaf(8))]);

        if let (Value::Node(fields), Some(stored)) = (&mut payload, stored) {
            fields.insert(String::from("sparse"), stored);
        }

        assert_stored(
            &w,
            "record",
            &Record::Entry {
                computed: 1,
                audit: 2,
                sparse,
                doubled: 3,
                each: 4,
            },
            object([("Entry", payload)]),
            Record::Entry {
                computed: 7,
                audit: 0,
                sparse,
                doubled: 3,
                each: 4,
            },
        );
    }
}

#[test]
fn an_element_of_a_tuple_variant_is_stored_at_its_position_among_those_stored_under_each_representation() {
    let db = ArborDb::create_in_memory().unwrap();
    let table = db.open_table("t").unwrap();
    let w = table.write().unwrap();
    let scratch = || Scratch(vec![9]);

    // The skipped element is left out, and the one after it takes its position.
    assert_stored(
        &w,
        "external",
        &TupleExternal::Pair(1, scratch(), 3),
        object([("Pair", list([leaf(1), leaf(3)]))]),
        TupleExternal::Pair(1, Scratch::default(), 3),
    );
    assert_stored(
        &w,
        "internal",
        &TupleInternal::Pair(1, scratch(), 3),
        beside_tag("Pair", object([("0", leaf(1)), ("1", leaf(3))])),
        TupleInternal::Pair(1, Scratch::default(), 3),
    );
    assert_stored(
        &w,
        "adjacent",
        &TupleAdjacent::Pair(1, scratch(), 3),
        object([("kind", text("Pair")), ("data", list([leaf(1), leaf(3)]))]),
        TupleAdjacent::Pair(1, Scratch::default(), 3),
    );
    assert_stored(
        &w,
        "untagged",
        &TupleUntagged::Pair(1, scratch(), 3),
        list([leaf(1), leaf(3)]),
        TupleUntagged::Pair(1, Scratch::default(), 3),
    );

    // A newtype variant whose element is left out is stored as a unit variant is.
    assert_stored(
        &w,
        "external",
        &TupleExternal::Cached(scratch()),
        object([("Cached", Value::Leaf(Scalar::Null))]),
        TupleExternal::Cached(Scratch::default()),
    );
    assert_stored(
        &w,
        "internal",
        &TupleInternal::Cached(scratch()),
        object([("kind", text("Cached"))]),
        TupleInternal::Cached(Scratch::default()),
    );
    assert_stored(
        &w,
        "adjacent",
        &TupleAdjacent::Cached(scratch()),
        object([("kind", text("Cached"))]),
        TupleAdjacent::Cached(Scratch::default()),
    );
    assert_stored(
        &w,
        "untagged",
        &TupleUntagged::Cached(scratch()),
        Value::Leaf(Scalar::Null),
        TupleUntagged::Cached(Scratch::default()),
    );

    // The element of a newtype variant is stored, and loaded, through `with`.
    assert_stored(
        &w,
        "external",
        &TupleExternal::Doubled(4),
        object([("Doubled", leaf(8))]),
        TupleExternal::Doubled(4),
    );
    assert_stored(
        &w,
        "internal",
        &TupleInternal::Doubled(4),
        beside_tag("Doubled", object([("0", leaf(8))])),
        TupleInternal::Doubled(4),
    );
    assert_stored(
        &w,
        "adjacent",
        &TupleAdjacent::Doubled(4),
        object([("kind", text("Doubled")), ("data", leaf(8))]),
        TupleAdjacent::Doubled(4),
    );
    assert_stored(
        &w,
        "untagged",
        &TupleUntagged::Doubled(4),
        leaf(8),
        TupleUntagged::Doubled(4),
    );
}

#[test]
fn an_element_of_a_tuple_variant_past_the_end_of_its_payload_loads_its_default_under_each_representation() {
    let db = ArborDb::create_in_memory().unwrap();
    let table = db.open_table("t").unwrap();
    let w = table.write().unwrap();

    assert_loads(
        &w,
        &object([("Pair", list([leaf(1)]))]),
        TupleExternal::Pair(1, Scratch::default(), 0),
    );
    assert_loads(
        &w,
        &beside_tag("Pair", object([("0", leaf(1))])),
        TupleInternal::Pair(1, Scratch::default(), 0),
    );
    assert_loads(
        &w,
        &object([("kind", text("Pair")), ("data", list([leaf(1)]))]),
        TupleAdjacent::Pair(1, Scratch::default(), 0),
    );
    assert_loads(&w, &list([leaf(1)]), TupleUntagged::Pair(1, Scratch::default(), 0));
}

#[test]
fn a_tuple_variant_loads_from_no_list_longer_than_its_own_under_each_representation() {
    let db = ArborDb::create_in_memory().unwrap();
    let table = db.open_table("t").unwrap();
    let w = table.write().unwrap();

    // A pair stores two of its elements: the skipped one makes no room for a third.
    let longer = || list([leaf(1), leaf(2), leaf(3)]);

    w.store_value("external", &object([("Pair", longer())])).unwrap();
    assert_eq!(
        w.load::<TupleExternal>("external").unwrap_err().to_string(),
        "unexpected vnode at 'Pair[2]': expected the end of the list, found leaf"
    );
    w.store_value("adjacent", &object([("kind", text("Pair")), ("data", longer())]))
        .unwrap();
    assert_eq!(
        w.load::<TupleAdjacent>("adjacent").unwrap_err().to_string(),
        "unexpected vnode at 'data[2]': expected the end of the list, found leaf"
    );

    // Beside the tag, the third stands at a name that the variant does not know.
    assert_loads(
        &w,
        &beside_tag("Pair", object([("0", leaf(1)), ("1", leaf(2)), ("2", leaf(3))])),
        TupleInternal::Pair(1, Scratch::default(), 2),
    );

    // An untagged variant gives way to the next, down to the first that stores as many elements, if any does.
    w.store_value("untagged", &longer()).unwrap();
    assert_matches!(
        w.load::<TupleUntagged>("untagged"),
        Err(AdbError::VariantNotFound { .. })
    );

    for (value, stored) in [
        (
            Growing::Stamp(1, Scratch::default(), Scratch::default()),
            list([leaf(1)]),
        ),
        (Growing::Pair(1, 2), list([leaf(1), leaf(2)])),
        (Growing::Triple(1, 2, 3), longer()),
        (Growing::Many(Vec::new()), list([])),
        (
            Growing::Many(vec![1, 2, 3, 4]),
            list([leaf(1), leaf(2), leaf(3), leaf(4)]),
        ),
    ] {
        w.store("growing", &value).unwrap();

        assert_eq!(w.load_value("growing").unwrap(), Some(stored));
        assert_eq!(w.load("growing").unwrap(), Some(value));
    }
}

#[test]
fn an_element_of_a_tuple_variant_takes_the_skip_family_and_custom_functions() {
    let db = ArborDb::create_in_memory().unwrap();
    let table = db.open_table("t").unwrap();
    let w = table.write().unwrap();

    // Stored, but never loaded.
    assert_stored(
        &w,
        "kept",
        &Elements::Kept(1, 2),
        object([("Kept", list([leaf(1), leaf(2)]))]),
        Elements::Kept(1, 0),
    );

    // The last element is left out while zero, and its default fills it back in.
    assert_stored(
        &w,
        "tail",
        &Elements::Tail(1, 0),
        object([("Tail", list([leaf(1)]))]),
        Elements::Tail(1, 0),
    );
    assert_stored(
        &w,
        "tail",
        &Elements::Tail(1, 5),
        object([("Tail", list([leaf(1), leaf(5)]))]),
        Elements::Tail(1, 5),
    );

    // An element that the variant never stores may follow the one it leaves out.
    assert_stored(
        &w,
        "before",
        &Elements::Before(1, 0, Scratch(vec![9])),
        object([("Before", list([leaf(1)]))]),
        Elements::Before(1, 0, Scratch::default()),
    );

    assert_stored(
        &w,
        "each",
        &Elements::Each(3, 4),
        object([("Each", list([leaf(6), leaf(4)]))]),
        Elements::Each(3, 4),
    );
}

#[test]
fn an_untagged_variant_whose_fields_are_all_defaulted_takes_no_vnode_of_another_kind() {
    let db = ArborDb::create_in_memory().unwrap();
    let table = db.open_table("t").unwrap();
    let w = table.write().unwrap();

    // A scalar is neither an object nor a list: it is the last variant's, though the others are tried first.
    assert_stored(&w, "level", &Setting::Level(3), leaf(3), Setting::Level(3));
    assert_stored(
        &w,
        "pair",
        &Setting::Pair(1, 2),
        list([leaf(1), leaf(2)]),
        Setting::Pair(1, 2),
    );
    assert_stored(
        &w,
        "full",
        &Setting::Full {
            level: 1,
            name:  String::from("x"),
        },
        object([("level", leaf(1)), ("name", text("x"))]),
        Setting::Full {
            level: 1,
            name:  String::from("x"),
        },
    );

    // An empty object and an empty list each take the variant of their kind, defaulted.
    assert_loads(
        &w,
        &object([]),
        Setting::Full {
            level: 0,
            name:  String::new(),
        },
    );
    assert_loads(&w, &list([]), Setting::Pair(0, 0));

    // A variant that never loads its element takes whatever the variants before it do not.
    assert_stored(&w, "num", &Anything::Num(1), leaf(1), Anything::Num(1));
    assert_stored(
        &w,
        "other",
        &Anything::Other(String::from("x")),
        text("x"),
        Anything::Other(String::new()),
    );
}

#[test]
fn an_untagged_variant_that_misses_a_field_or_an_element_it_requires_gives_way_to_the_next() {
    let db = ArborDb::create_in_memory().unwrap();
    let table = db.open_table("t").unwrap();
    let w = table.write().unwrap();

    // An object without `r` is no circle, and a list of two elements no triple: each takes the next variant.
    assert_stored(
        &w,
        "circle",
        &Figure::Circle {
            r: 1,
        },
        object([("r", leaf(1))]),
        Figure::Circle {
            r: 1,
        },
    );
    assert_stored(
        &w,
        "square",
        &Figure::Square {
            side: 2,
        },
        object([("side", leaf(2))]),
        Figure::Square {
            side: 2,
        },
    );
    assert_stored(
        &w,
        "triple",
        &Figure::Triple(1, 2, 3),
        list([leaf(1), leaf(2), leaf(3)]),
        Figure::Triple(1, 2, 3),
    );
    assert_stored(
        &w,
        "pair",
        &Figure::Pair(1, 2),
        list([leaf(1), leaf(2)]),
        Figure::Pair(1, 2),
    );

    // An object that holds neither field, and a list of one element, take no variant.
    for (at, value) in [("neither", object([("h", leaf(1))])), ("single", list([leaf(1)]))] {
        w.store_value(at, &value).unwrap();

        assert_matches!(w.load::<Figure>(at), Err(AdbError::VariantNotFound { .. }), "{at}");
    }
}

#[test]
fn a_struct_variant_flattens_a_type_parameter_beside_the_tag_and_names_a_field_like_the_tag_but_stores_it_apart() {
    let db = ArborDb::create_in_memory().unwrap();
    let table = db.open_table("t").unwrap();
    let w = table.write().unwrap();

    let doc = Wrapped::Doc {
        title: String::from("T"),
        inner: Meta {
            created: 1,
        },
    };
    let stored = object([("kind", text("Doc")), ("title", text("T")), ("created", leaf(1))]);

    w.store("doc", &doc).unwrap();
    assert_eq!(w.load_value("doc").unwrap(), Some(stored));
    assert_eq!(w.load::<Wrapped<Meta>>("doc").unwrap(), Some(doc));

    // A field named like the tag, renamed or skipped, leaves the tag in place.
    assert_stored(
        &w,
        "renamed",
        &BesideTag::Renamed {
            kind: 1,
        },
        object([("kind", text("Renamed")), ("k", leaf(1))]),
        BesideTag::Renamed {
            kind: 1,
        },
    );
    assert_stored(
        &w,
        "skipped",
        &BesideTag::Skipped {
            kind: 1,
            n:    2,
        },
        object([("kind", text("Skipped")), ("n", leaf(2))]),
        BesideTag::Skipped {
            kind: 0,
            n:    2,
        },
    );

    // The skipped element leaves the key `1` to the tag.
    assert_stored(
        &w,
        "numbered",
        &Numbered::A(5, 6),
        object([("0", leaf(5)), ("1", text("A"))]),
        Numbered::A(5, 0),
    );
}

#[test]
fn rename_all_renames_the_tags_of_the_variants_but_not_their_fields() {
    let db = ArborDb::create_in_memory().unwrap();
    let table = db.open_table("t").unwrap();
    let w = table.write().unwrap();

    assert_stored(
        &w,
        "casing",
        &Casing::SomeVariant {
            some_field: 1,
        },
        object([("someVariant", object([("some_field", leaf(1))]))]),
        Casing::SomeVariant {
            some_field: 1,
        },
    );
}

#[test]
fn a_field_of_a_variant_may_take_a_name_that_the_generated_code_uses_under_each_representation() {
    let db = ArborDb::create_in_memory().unwrap();
    let table = db.open_table("t").unwrap();
    let w = table.write().unwrap();

    let external = NamesExternal::V {
        writer:    1,
        reader:    2,
        at:        3,
        payload:   4,
        tag:       5,
        __payload: 6,
    };
    let internal = NamesInternal::V {
        writer: 1,
        reader: 2,
        at:     3,
        __tag:  4,
    };
    let adjacent = NamesAdjacent::V {
        writer:    1,
        reader:    2,
        at:        3,
        __payload: 4,
    };
    let untagged = NamesUntagged::V {
        writer:   1,
        reader:   2,
        at:       3,
        __field0: 4,
    };

    w.store("external", &external).unwrap();
    w.store("internal", &internal).unwrap();
    w.store("adjacent", &adjacent).unwrap();
    w.store("untagged", &untagged).unwrap();

    assert_eq!(w.load::<NamesExternal>("external").unwrap(), Some(external));
    assert_eq!(w.load::<NamesInternal>("internal").unwrap(), Some(internal));
    assert_eq!(w.load::<NamesAdjacent>("adjacent").unwrap(), Some(adjacent));
    assert_eq!(w.load::<NamesUntagged>("untagged").unwrap(), Some(untagged));
    assert_eq!(
        w.load_value("untagged").unwrap(),
        Some(object([
            ("writer", leaf(1)),
            ("reader", leaf(2)),
            ("at", leaf(3)),
            ("__field0", leaf(4)),
        ]))
    );
}

#[test]
fn an_attribute_that_an_element_of_a_tuple_variant_cannot_take_fails_to_compile() {
    trybuild::TestCases::new().compile_fail("tests/ui/elements/*.rs");
}
