//! A raw identifier names a field or a variant by its name alone, without its `r#`, as Serde does:
//! a field `r#type` is stored at `type`, and `rename_all` applies to that name;
//! a variant `r#Loop` is tagged `Loop`, and a type `r#Type` is described as `Type`.
//! The accessors keep the raw identifier.
//! A field renamed to the name of a raw identifier beside it fails to compile (`tests/ui/names/raw.rs`).

#![cfg(feature = "derive")]

use arbordb::{data::Scalar, txn::WriteTxn, AData, ArborDb, Value};

use std::fmt::Debug;

/// A struct whose field is named by a raw identifier, and indexed through it.
#[derive(AData, Debug, PartialEq)]
#[arbor(index(name = "by_type", columns(r#type)))]
struct Token {
    r#type: String,
}

/// A struct whose raw-named field `rename_all` renames.
#[derive(AData, Debug, PartialEq)]
#[arbor(rename_all = "camelCase")]
struct Camel {
    r#type_name: String,
}

/// An externally tagged enum whose variants are named by raw identifiers,
/// one of which holds a field named by a raw identifier too.
#[derive(AData, Debug, PartialEq)]
enum Keyword {
    r#Loop,
    r#Match(i64),
    r#Ref { r#type: i64 },
}

/// An internally tagged enum whose variant and the field of its payload are named by raw identifiers,
/// renamed by `rename_all`.
#[derive(AData, Debug, PartialEq)]
#[arbor(tag = "kind", rename_all = "snake_case")]
enum Statement {
    r#WhileLoop { r#type: i64 },
}

/// A struct named by a raw identifier.
#[derive(AData, Debug, PartialEq)]
struct r#Type {
    n: i64,
}

/// An enum named by a raw identifier.
#[derive(AData, Debug, PartialEq)]
enum r#Mode {
    On,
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

/// Asserts that `value` is stored at `at` as `stored`, and that `stored`, written as it is, loads back as `value`.
fn assert_stored<T: AData + Debug + PartialEq>(w: &WriteTxn, at: &str, value: T, stored: Value) {
    w.store(at, &value).unwrap();
    assert_eq!(w.load_value(at).unwrap(), Some(stored.clone()), "{at}");

    w.store_value(at, &stored).unwrap();
    assert_eq!(w.load::<T>(at).unwrap(), Some(value), "{at}");
}

#[test]
fn a_raw_identifier_is_stored_at_its_name() {
    let db = ArborDb::create_in_memory().unwrap();
    let table = db.open_table("t").unwrap();
    let w = table.write().unwrap();

    assert_stored(
        &w,
        "token",
        Token {
            r#type: String::from("word"),
        },
        object([("type", text("word"))]),
    );

    assert_stored(
        &w,
        "camel",
        Camel {
            r#type_name: String::from("word"),
        },
        object([("typeName", text("word"))]),
    );

    assert_stored(
        &w,
        "loop",
        Keyword::r#Loop,
        object([("Loop", Value::Leaf(Scalar::Null))]),
    );
    assert_stored(&w, "match", Keyword::r#Match(1), object([("Match", leaf(1))]));
    assert_stored(
        &w,
        "ref",
        Keyword::r#Ref {
            r#type: 2,
        },
        object([("Ref", object([("type", leaf(2))]))]),
    );

    assert_stored(
        &w,
        "while",
        Statement::r#WhileLoop {
            r#type: 3,
        },
        object([("kind", text("while_loop")), ("type", leaf(3))]),
    );

    assert_stored(
        &w,
        "type",
        r#Type {
            n: 4,
        },
        object([("n", leaf(4))]),
    );
    assert_stored(&w, "mode", r#Mode::On, object([("On", Value::Leaf(Scalar::Null))]));
}

#[test]
fn the_descriptors_name_a_raw_identifier_without_its_prefix() {
    assert_eq!(ArborTokenDesc::FIELDS, &["type"]);
    assert_eq!(ArborCamelDesc::FIELDS, &["typeName"]);
    assert_eq!(ArborKeywordDesc::VARIANTS, &["Loop", "Match", "Ref"]);
    assert_eq!(ArborStatementDesc::VARIANTS, &["while_loop"]);
    assert_eq!(ArborTypeDesc::TYPE_NAME, "Type");
    assert_eq!(ArborModeDesc::TYPE_NAME, "Mode");
}

#[test]
fn the_accessors_keep_the_raw_identifier() {
    let db = ArborDb::create_in_memory().unwrap();
    let table = db.open_table("t").unwrap();

    {
        let w = table.write().unwrap();

        w.store(
            "token",
            &Token {
                r#type: String::from("word"),
            },
        )
        .unwrap();

        {
            let token: ArborTokenMut = w.fetch_mut("token").unwrap().unwrap();

            token.type_mut().set(&String::from("name")).unwrap();
        }

        w.commit().unwrap();
    }

    let r = table.read().unwrap();
    let token: ArborToken<'static> = r.fetch("token").unwrap().unwrap();

    assert_eq!(token.r#type().get().unwrap(), "name");
}

#[test]
fn an_index_column_named_by_a_raw_identifier_reads_the_field_at_its_name() {
    let db = ArborDb::create_in_memory().unwrap();
    let table = db.open_table("t").unwrap();

    table.create_indexes::<Token>("tokens/*").unwrap();

    {
        let w = table.write().unwrap();

        w.store_value("tokens/a", &object([("type", text("word"))])).unwrap();
        w.commit().unwrap();
    }

    let r = table.read().unwrap();

    assert_eq!(
        r.find::<Token>("by_type", &[Scalar::Str(String::from("word"))])
            .unwrap(),
        vec![Token {
            r#type: String::from("word"),
        }],
    );
}
