//! An attribute that does nothing where it is written:
//! one that the derive never reads there, as the `tag` of a struct,
//! or one that only repeats what another one there already does, as `skip_load` beside `skip`.
//!
//! It would compile, and read as one that applies, so the derive refuses it, pointing at it,
//! all those of a definition at once: on a type, on a variant, on a field and on an element of a tuple variant
//! (the cases under `tests/ui/unused`, with those of `tests/skipped_fields.rs`, `tests/delegated.rs`,
//! `tests/variant_fields.rs` and `tests/shared_tags.rs`).
//!
//! It takes any other, though it may change nothing yet, or nothing that the derive could tell:
//!
//! - one that states what the derive does without it: a name, a casing, a bound, the direction of a column;
//! - one that waits for what it applies to, as a `content` where no variant has a payload;
//! - a `default` that the type of its field makes useless, or that of the element after it;
//! - an alias that two fields share, for a field that the two replace;
//! - a variant of an untagged enum that an earlier one hides, since the first that loads wins;
//! - an empty `#[arbor()]`.

#![cfg(feature = "derive")]

use std::{fmt::Debug, marker::PhantomData};

use arbordb::{
    data::Scalar,
    index::{AIndexed, IndexColumn, IndexDef},
    path::VPath,
    AData,
    ArborDb,
    Table,
    Value,
};

/// The value one, the default of an element that names a function.
fn one() -> i64 {
    1
}

/// A leaf that holds an integer.
fn int(value: i64) -> Value {
    Value::Leaf(Scalar::I64(value))
}

/// A leaf that holds a text.
fn text(value: &str) -> Value {
    Value::Leaf(Scalar::Str(value.to_string()))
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

/// An empty table of a new database.
fn table() -> Table {
    ArborDb::create_in_memory().unwrap().open_table("t").unwrap()
}

/// Asserts that `typed` is stored as `value`, and loads back from it.
#[track_caller]
fn stored_as<T: AData + Debug + PartialEq>(typed: T, value: Value) {
    let table = table();
    let w = table.write().unwrap();

    w.store("v", &typed).unwrap();
    assert_eq!(w.load_value("v").unwrap(), Some(value));
    assert_eq!(w.load::<T>("v").unwrap(), Some(typed));
}

/// Asserts that `value` loads as `typed`.
#[track_caller]
fn loads_as<T: AData + Debug + PartialEq>(value: Value, typed: T) {
    let table = table();
    let w = table.write().unwrap();

    w.store_value("v", &value).unwrap();
    assert_eq!(w.load::<T>("v").unwrap(), Some(typed));
}

#[test]
fn an_attribute_that_does_nothing_where_it_is_written_fails_to_compile() {
    trybuild::TestCases::new().compile_fail("tests/ui/unused/*.rs");
}

/// A struct whose attributes state what the derive does without them.
#[derive(AData, Debug, PartialEq)]
#[arbor(rename_all = "snake_case", bound = "T: AData")]
#[arbor(index(name = "by_age", columns(age asc)))]
struct Member<T> {
    #[arbor(rename = "name")]
    name:  String,
    age:   i64,
    badge: T,
}

/// An enum whose attributes state what the derive does without them.
#[derive(AData, Debug, PartialEq)]
#[arbor(rename_all = "PascalCase")]
enum Access {
    #[arbor(rename = "Open")]
    Open,
    MembersOnly(i64),
}

#[test]
fn an_attribute_may_state_what_the_derive_does_without_it() {
    stored_as(
        Member {
            name:  String::from("Ann"),
            age:   40,
            badge: 7_i64,
        },
        object([("name", text("Ann")), ("age", int(40)), ("badge", int(7))]),
    );
    assert_eq!(
        Member::<i64>::index_defs("members/*"),
        vec![IndexDef::new(
            String::from("by_age"),
            String::from("members/*"),
            vec![IndexColumn::asc(VPath::root().child_name("age"))],
            false,
        )],
    );

    stored_as(Access::Open, object([("Open", Value::Leaf(Scalar::Null))]));
    stored_as(Access::MembersOnly(3), object([("MembersOnly", int(3))]));
}

/// An enum with no payload yet, whose `content` waits for a variant with one.
#[derive(AData, Debug, PartialEq)]
#[arbor(tag = "kind", content = "body")]
enum Status {
    Open,
    Closed,
}

/// A struct whose fields each have a `rename`, which leaves `rename_all` none to rename yet.
#[derive(AData, Debug, PartialEq)]
#[arbor(rename_all = "camelCase")]
struct Login {
    #[arbor(rename = "user")]
    user_name: String,
    #[arbor(rename = "at")]
    logged_at: i64,
}

#[test]
fn an_attribute_may_wait_for_what_it_applies_to() {
    stored_as(Status::Open, object([("kind", text("Open"))]));
    stored_as(Status::Closed, object([("kind", text("Closed"))]));

    stored_as(
        Login {
            user_name: String::from("Ann"),
            logged_at: 5,
        },
        object([("user", text("Ann")), ("at", int(5))]),
    );
}

/// A struct whose field loads as `None` from a missing vnode, whether it has a `default` or not.
#[derive(AData, Debug, PartialEq)]
struct Note {
    text:  String,
    #[arbor(default)]
    title: Option<String>,
}

/// A struct stored as a list, whose second field a list too short for the first one lacks as well:
/// an option, which loads without a `default` of its own.
#[derive(AData, Debug, PartialEq)]
#[arbor(positional)]
struct Span {
    #[arbor(default = "one")]
    from: i64,
    to:   Option<i64>,
}

/// An enum whose elements have a default: the first of a pair, which the second, an option, may miss as well,
/// that of a newtype variant, whose payload stands in a field of its own, and one never loaded.
#[derive(AData, Debug, PartialEq)]
#[arbor(tag = "t", content = "c")]
enum Range {
    Between(#[arbor(default = "one")] i64, Option<i64>),
    From(#[arbor(default)] i64),
    To(#[arbor(skip_load, default = "one")] i64),
}

/// An externally tagged enum whose newtype variants hold an element never loaded, whose default a function gives.
#[derive(AData, Debug, PartialEq)]
enum Limit {
    Kept(#[arbor(skip_load, default = "one")] i64),
    Lost(#[arbor(skip, default = "one")] i64),
}

#[test]
fn a_default_fills_in_what_the_value_may_miss() {
    loads_as(
        object([("text", text("hi"))]),
        Note {
            text:  String::from("hi"),
            title: None,
        },
    );

    loads_as(
        Value::List(Vec::new()),
        Span {
            from: 1,
            to:   None,
        },
    );
    loads_as(
        object([("t", text("Between")), ("c", Value::List(Vec::new()))]),
        Range::Between(1, None),
    );
    loads_as(object([("t", text("From"))]), Range::From(0));
    loads_as(object([("t", text("To")), ("c", int(9))]), Range::To(1));

    loads_as(object([("Kept", int(9))]), Limit::Kept(1));
    loads_as(object([("Lost", Value::Leaf(Scalar::Null))]), Limit::Lost(1));
}

/// A struct whose `bound` asks more of a lifetime than the derive does, which asks nothing of one.
#[derive(AData, Debug, PartialEq)]
#[arbor(bound = "'a: 'static")]
struct Marked<'a> {
    id: i64,
    #[arbor(skip)]
    of: PhantomData<&'a str>,
}

/// A type that is not `AData`.
#[derive(Debug, PartialEq)]
struct Opaque;

/// A struct whose empty `bound` takes the place of that which the derive adds, on a type that it never stores.
#[derive(AData, Debug, PartialEq)]
#[arbor(bound = "")]
struct Typed<T> {
    id: i64,
    #[arbor(skip)]
    of: PhantomData<T>,
}

#[test]
fn a_bound_may_ask_of_a_lifetime_or_ask_nothing_of_a_type() {
    stored_as(
        Marked {
            id: 1,
            of: PhantomData,
        },
        object([("id", int(1))]),
    );
    stored_as(
        Typed::<Opaque> {
            id: 2,
            of: PhantomData,
        },
        object([("id", int(2))]),
    );
}

/// A struct whose two fields take the place of one, `name`, which older values hold.
#[derive(AData, Debug, PartialEq)]
struct Person {
    #[arbor(alias = "name")]
    first: String,
    #[arbor(alias = "name")]
    last:  String,
}

#[test]
fn two_fields_may_share_an_alias() {
    loads_as(
        object([("name", text("Ann Lee"))]),
        Person {
            first: String::from("Ann Lee"),
            last:  String::from("Ann Lee"),
        },
    );
    stored_as(
        Person {
            first: String::from("Ann"),
            last:  String::from("Lee"),
        },
        object([("first", text("Ann")), ("last", text("Lee"))]),
    );
}

/// An untagged enum whose second variant holds what the first one does, and so never loads.
#[derive(AData, Debug, PartialEq)]
#[arbor(untagged, expecting = "a number")]
enum Number {
    Count(i64),
    Size(i64),
    Text(String),
}

#[test]
fn an_untagged_variant_may_stand_after_one_that_takes_its_values() {
    let table = table();
    let w = table.write().unwrap();

    // The first variant that loads wins, as in Serde: a value of the second loads as the first.
    w.store("size", &Number::Size(3)).unwrap();
    assert_eq!(w.load_value("size").unwrap(), Some(int(3)));
    assert_eq!(w.load::<Number>("size").unwrap(), Some(Number::Count(3)));

    stored_as(Number::Text(String::from("three")), text("three"));

    // `expecting` explains a value that no variant takes.
    w.store_value("list", &Value::List(Vec::new())).unwrap();
    assert!(w.load::<Number>("list").unwrap_err().to_string().contains("a number"));
}

/// A definition with an `#[arbor()]` that gives nothing on each of its sites, as a macro may write it.
#[derive(AData, Debug, PartialEq)]
#[arbor()]
enum Event {
    #[arbor()]
    Login {
        #[arbor()]
        at: i64,
    },
    Move(#[arbor()] i64, i64),
}

#[test]
fn an_attribute_may_give_nothing() {
    stored_as(
        Event::Login {
            at: 5,
        },
        object([("Login", object([("at", int(5))]))]),
    );
    stored_as(Event::Move(1, 2), object([("Move", Value::List(vec![int(1), int(2)]))]));
}
