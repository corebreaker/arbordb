//! Names that a path cannot carry as one name: `.` and `..`, which a path takes for steps,
//! to the vnode itself and to its parent, the empty name, and a name holding a `/`, a `[` or a `]`,
//! which the text of a path reads as no name, as two names, or as a list index.
//!
//! The derive refuses each of them at compile time where it stores or loads a vnode at the name
//! (the cases under `tests/ui/reserved`): the `rename` and each alias of a field, the `tag` and the `content`
//! of an enum, and under external tagging, the tag of a variant and each of its aliases.
//! A field stored at `.` or `..` would never load back, and an index column on a field stored at any other such name
//! would read another path, since the registry records each column, and each of its aliases, as its text.
//! An `IndexDef` built by hand can still hold such a name, which `VPath::child_name` takes as it comes:
//! a table refuses to create an index with a column that reads it, with `InvalidPath`, and registers nothing.
//! A name that merely holds a dot, as `.name` or `...` do, is no step, and a path carries it.

#![cfg(feature = "derive")]

use arbordb::{
    data::Scalar,
    index::{AIndexed, IndexColumn, IndexDef},
    path::VPath,
    AData,
    AdbError,
    ArborDb,
    Value,
};

use std::collections::BTreeMap;

/// A file whose fields are stored at names that hold dots, which a path carries, under an index on its size,
/// which it loads from `size.bytes` where an older file holds it there.
#[derive(AData, Debug, Clone, PartialEq)]
#[arbor(index(name = "by_size", columns(size), unique))]
struct Dotted {
    #[arbor(rename = ".name")]
    name: String,
    #[arbor(rename = "...", alias = "size.bytes")]
    size: i64,
}

fn dotted(name: &str, size: i64) -> Dotted {
    Dotted {
        name: name.into(),
        size,
    }
}

/// A file as the value holds it, its name at `.name` and its size at `size`, the name given.
fn stored_dotted(name: &str, (at, size): (&str, i64)) -> Value {
    let fields = [
        (String::from(".name"), Value::Leaf(Scalar::Str(name.into()))),
        (String::from(at), Value::Leaf(Scalar::I64(size))),
    ];

    Value::Node(BTreeMap::from(fields))
}

/// An internally tagged enum, whose variants have tags that no name may be:
/// a tag is a value, stored at the name `kind`, rather than a name.
#[derive(AData, Debug, PartialEq)]
#[arbor(tag = "kind")]
enum Shape {
    #[arbor(rename = "a/b", alias = "..")]
    Square { side: i64 },
    #[arbor(rename = "")]
    Dot,
}

/// An object of the given fields, each an `i64`.
fn object(fields: &[(&str, i64)]) -> Value {
    let fields = fields
        .iter()
        .map(|(name, value)| (String::from(*name), Value::Leaf(Scalar::I64(*value))));

    Value::Node(BTreeMap::from_iter(fields))
}

/// An index named `name` over the files of `files/*`, with one column.
fn index(name: &str, column: IndexColumn) -> IndexDef {
    IndexDef::new(String::from(name), String::from("files/*"), vec![column], false)
}

#[test]
fn names_that_a_path_cannot_carry_fail_to_compile() {
    trybuild::TestCases::new().compile_fail("tests/ui/reserved/*.rs");
}

#[test]
fn a_name_that_holds_a_dot_is_no_step_and_its_index_reads_back_from_the_registry_as_declared() {
    let db = ArborDb::create_in_memory().unwrap();
    let table = db.open_table("t").unwrap();

    {
        let w = table.write().unwrap();
        w.store_value("files/old", &stored_dotted("old", ("size.bytes", 7)))
            .unwrap();
        w.commit().unwrap();
    }

    table.create_indexes::<Dotted>("files/*").unwrap();

    // The registry reads the index back as the type declares it: declared again, it is the same schema.
    assert_eq!(
        table.index_def("by_size").unwrap(),
        Dotted::index_defs("files/*").into_iter().next()
    );
    table.create_indexes::<Dotted>("files/*").unwrap();

    let w = table.write().unwrap();
    w.store("files/new", &dotted("new", 9)).unwrap();

    assert_eq!(
        w.load_value("files/new").unwrap(),
        Some(stored_dotted("new", ("...", 9)))
    );
    assert_eq!(w.get_as::<i64>("files/new", "...").unwrap(), Some(9));
    assert_eq!(w.get_as::<i64>("files/old", "size.bytes").unwrap(), Some(7));

    // Each file is indexed under the size it loads with, the old one under the size at its alias.
    assert_eq!(w.load::<Dotted>("files/old").unwrap(), Some(dotted("old", 7)));
    assert_eq!(
        w.find::<Dotted>("by_size", &[]).unwrap(),
        [dotted("old", 7), dotted("new", 9)]
    );
    assert!(w.find::<Dotted>("by_size", &[Scalar::Null]).unwrap().is_empty());
    w.commit().unwrap();
}

#[test]
fn the_tag_of_an_internally_tagged_variant_is_a_value_and_may_hold_what_no_name_may() {
    let db = ArborDb::create_in_memory().unwrap();
    let table = db.open_table("t").unwrap();
    let w = table.write().unwrap();

    w.store(
        "square",
        &Shape::Square {
            side: 3,
        },
    )
    .unwrap();
    w.store("dot", &Shape::Dot).unwrap();

    assert_eq!(w.get("square", "kind").unwrap(), Some(Scalar::Str(String::from("a/b"))));
    assert_eq!(w.get("dot", "kind").unwrap(), Some(Scalar::Str(String::new())));
    assert_eq!(
        w.load::<Shape>("square").unwrap(),
        Some(Shape::Square {
            side: 3,
        })
    );
    assert_eq!(w.load::<Shape>("dot").unwrap(), Some(Shape::Dot));

    // A value tagged with the alias `..` loads as the variant, as any other alias does.
    let old = BTreeMap::from([
        (String::from("kind"), Value::Leaf(Scalar::Str(String::from("..")))),
        (String::from("side"), Value::Leaf(Scalar::I64(4))),
    ]);

    w.store_value("old", &Value::Node(old)).unwrap();
    assert_eq!(
        w.load::<Shape>("old").unwrap(),
        Some(Shape::Square {
            side: 4,
        })
    );
}

#[test]
fn an_index_with_a_column_that_reads_a_name_its_text_cannot_carry_is_refused_and_registers_nothing() {
    let db = ArborDb::create_in_memory().unwrap();
    let table = db.open_table("t").unwrap();

    for name in ["", "size/bytes", "tags[0]", "size]", "size["] {
        let at_name = VPath::root().child_name(name);
        let nested = VPath::root().child_name("stats").child_name(name);
        let aliased = IndexColumn::asc(VPath::root().child_name("size")).with_alias(at_name.clone());

        // Whether the column reads the name at its path, below another name, or at an alias.
        for column in [IndexColumn::asc(at_name), IndexColumn::desc(nested), aliased] {
            let def = index("by_odd", column);

            assert!(
                matches!(table.create_index(&def), Err(AdbError::InvalidPath(_))),
                "{name:?}"
            );
            assert!(
                matches!(table.ensure_index(&def), Err(AdbError::InvalidPath(_))),
                "{name:?}"
            );
            assert!(!table.has_index("by_odd").unwrap(), "{name:?}");
        }
    }

    // The table creates an index as before, which reads the names it was given.
    {
        let w = table.write().unwrap();
        w.store_value("files/a", &object(&[("size", 10)])).unwrap();
        w.commit().unwrap();
    }

    let by_size = index("by_size", IndexColumn::asc(VPath::root().child_name("size")));
    table.create_index(&by_size).unwrap();
    assert_eq!(table.index_def("by_size").unwrap(), Some(by_size.clone()));

    // Under the name of that index, an unrecordable definition is refused as such, rather than as another schema;
    // `ensure_index` leaves the index there as it is, without a look at the definition.
    let slashed = index("by_size", IndexColumn::asc(VPath::root().child_name("size/bytes")));
    assert!(matches!(table.create_index(&slashed), Err(AdbError::InvalidPath(_))));
    table.ensure_index(&slashed).unwrap();
    assert_eq!(table.index_def("by_size").unwrap(), Some(by_size));

    let r = table.read().unwrap();
    let found = r.find::<BTreeMap<String, i64>>("by_size", &[Scalar::I64(10)]).unwrap();
    assert_eq!(found, [BTreeMap::from([(String::from("size"), 10)])]);
}
