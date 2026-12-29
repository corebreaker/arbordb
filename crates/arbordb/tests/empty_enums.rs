//! An enum with no variant, under each tagging, as Serde's derives take one, and the never type, `!`.
//!
//! Neither has a value: each stands for one that cannot exist,
//! as the argument of a generic type that asks it to be `AData`, such as the error of an outcome that never fails.
//! So nothing stores one, and a type that takes it stores its own values, loads them and opens them as with any other.
//! Loading one fails, whatever the value found, as loading any enum does where none of its variants takes the value.

#![cfg(feature = "derive")]

use std::{assert_matches, collections::BTreeMap, convert::Infallible, fmt::Debug};

use arbordb::{data::Scalar, AData, AdbError, ArborDb, Table, Value};

/// An enum with no variant.
#[derive(AData, Debug, PartialEq)]
enum Never {}

/// One that would store its tag beside its payload.
#[derive(AData, Debug, PartialEq)]
#[arbor(tag = "kind")]
enum NeverInternal {}

/// One that would store its tag and its payload in two fields.
#[derive(AData, Debug, PartialEq)]
#[arbor(tag = "kind", content = "of")]
enum NeverAdjacent {}

/// One that would store its payload bare.
#[derive(AData, Debug, PartialEq)]
#[arbor(untagged)]
enum NeverUntagged {}

/// One for each `N`, which tells what it expects.
#[derive(AData, Debug, PartialEq)]
#[arbor(expecting = "a value that cannot exist")]
enum Nothing<const N: usize> {}

/// The outcome of a step: what it gives, or why it fails, at once or after some tries.
#[derive(AData, Debug, PartialEq)]
enum Outcome<T, E> {
    Done(T),
    Failed(E),
    GaveUp { tries: i64, last: E },
}

/// An outcome that tells which it is by its shape alone.
#[derive(AData, Debug, PartialEq)]
#[arbor(untagged)]
enum Bare<T, E> {
    Failed(E),
    GaveUp { tries: i64, last: E },
    Both(T, E),
    Done(T),
}

/// The report of a step, which holds errors in each container.
#[derive(AData, Debug, PartialEq)]
struct Report<E> {
    outcome: Outcome<i64, E>,
    bare:    Bare<i64, E>,
    warning: Option<E>,
    earlier: Vec<E>,
    by_step: BTreeMap<String, E>,
}

fn object<const N: usize>(fields: [(&str, Value); N]) -> Value {
    Value::Node(
        fields
            .map(|(name, value)| (String::from(name), value))
            .into_iter()
            .collect(),
    )
}

fn int(value: i64) -> Value {
    Value::Leaf(Scalar::I64(value))
}

fn text(value: &str) -> Value {
    Value::Leaf(Scalar::Str(String::from(value)))
}

/// A table that holds each of `values` at its name.
fn table_of<const N: usize>(values: [(&str, Value); N]) -> Table {
    let db = ArborDb::create_in_memory().unwrap();
    let table = db.open_table("t").unwrap();
    let w = table.write().unwrap();

    for (name, value) in &values {
        w.store_value(*name, value).unwrap();
    }

    w.commit().unwrap();

    table
}

/// Checks that a report stores, loads and opens what it holds where its errors, of the type `E`, have no value.
#[track_caller]
fn holds_none<E: AData + Debug + PartialEq>() {
    let table = table_of([]);
    let w = table.write().unwrap();
    let report = Report::<E> {
        outcome: Outcome::Done(1),
        bare:    Bare::Done(2),
        warning: None,
        earlier: Vec::new(),
        by_step: BTreeMap::new(),
    };

    w.store("report", &report).unwrap();
    assert_eq!(w.load::<Report<E>>("report").unwrap(), Some(report));

    {
        let opened = w.fetch_mut::<ArborReportMut<'_, E>>("report").unwrap().unwrap();

        opened.warning_mut().clear().unwrap();
        assert!(opened.earlier_mut().is_empty().unwrap());
    }

    w.commit().unwrap();

    let stored = object([
        ("outcome", object([("Done", int(1))])),
        ("bare", int(2)),
        ("warning", Value::Leaf(Scalar::Null)),
        ("earlier", Value::List(Vec::new())),
        ("by_step", object([])),
    ]);
    let r = table.read().unwrap();
    assert_eq!(r.load_value("report").unwrap(), Some(stored));

    let opened = r.fetch::<ArborReport<'_, E>>("report").unwrap().unwrap();
    assert_eq!(opened.outcome().variant().unwrap(), "Done");
    assert!(opened.warning().get().unwrap().is_none());
    assert!(opened.earlier().get(0).unwrap().is_none());
    assert!(opened.by_step().is_empty().unwrap());
}

#[test]
fn a_type_stores_its_values_where_an_argument_of_it_has_none() {
    holds_none::<Never>();
    holds_none::<NeverInternal>();
    holds_none::<NeverAdjacent>();
    holds_none::<NeverUntagged>();
    holds_none::<Nothing<3>>();
    holds_none::<!>();
    holds_none::<Infallible>();
}

/// The error with which the value at `name` in `table` fails to load as a `T`.
#[track_caller]
fn refused<T: AData + Debug>(table: &Table, name: &str) -> String {
    table.read().unwrap().load::<T>(name).unwrap_err().to_string()
}

#[test]
fn no_value_loads_as_an_enum_with_no_variant() {
    let table = table_of([
        ("external", object([("Some", int(1))])),
        ("internal", object([("kind", text("Some")), ("id", int(1))])),
        ("adjacent", object([("kind", text("Some")), ("of", int(1))])),
        ("null", Value::Leaf(Scalar::Null)),
        ("leaf", int(1)),
        ("list", Value::List(vec![int(1)])),
        ("object", object([])),
    ]);

    // Each finds the tag where its tagging stores one, and has no variant that takes it.
    for error in [
        refused::<Never>(&table, "external"),
        refused::<NeverInternal>(&table, "internal"),
        refused::<NeverAdjacent>(&table, "adjacent"),
    ] {
        assert_eq!(error, "no variant takes the value at '', tagged 'Some'");
    }

    assert_eq!(
        refused::<Nothing<0>>(&table, "external"),
        "no variant takes the value at '', tagged 'Some': expected a value that cannot exist"
    );

    // An empty object holds no tag.
    assert_eq!(refused::<Never>(&table, "object"), "no variant takes the value at ''");

    // The never type takes no tag: it tells that no vnode is one of its values.
    assert_eq!(
        refused::<!>(&table, "list"),
        "unexpected vnode at '': expected none, as `!` has no value, found list"
    );

    // Nothing is of a type that has no value, whatever its shape.
    for name in ["external", "internal", "adjacent", "null", "leaf", "list", "object"] {
        refused::<Never>(&table, name);
        refused::<NeverInternal>(&table, name);
        refused::<NeverAdjacent>(&table, name);
        refused::<!>(&table, name);

        let error = refused::<NeverUntagged>(&table, name);
        assert_eq!(error, "no variant takes the value at ''", "{name}");
    }
}

#[test]
fn a_variant_that_would_hold_one_never_loads() {
    let table = table_of([
        ("done", object([("Done", int(1))])),
        ("failed", object([("Failed", object([("Some", int(1))]))])),
        (
            "gave_up",
            object([("GaveUp", object([("tries", int(2)), ("last", int(1))]))]),
        ),
        ("bare", int(1)),
        ("list", Value::List(vec![int(1), int(1)])),
        ("object", object([("tries", int(2)), ("last", int(1))])),
        ("none", Value::List(Vec::new())),
    ]);
    let r = table.read().unwrap();

    assert_eq!(r.load::<Outcome<i64, Never>>("done").unwrap(), Some(Outcome::Done(1)));
    assert_eq!(r.load::<Bare<i64, Never>>("bare").unwrap(), Some(Bare::Done(1)));
    assert_eq!(r.load::<Vec<Never>>("none").unwrap(), Some(Vec::new()));
    assert_eq!(r.load::<Outcome<i64, !>>("done").unwrap(), Some(Outcome::Done(1)));
    assert_eq!(r.load::<Bare<i64, !>>("bare").unwrap(), Some(Bare::Done(1)));
    assert_eq!(r.load::<Vec<!>>("none").unwrap(), Some(Vec::new()));

    refused::<Outcome<i64, Never>>(&table, "failed");
    refused::<Outcome<i64, Never>>(&table, "gave_up");
    refused::<Bare<i64, Never>>(&table, "list");
    refused::<Bare<i64, Never>>(&table, "object");
    refused::<Vec<Never>>(&table, "list");
    refused::<Outcome<i64, !>>(&table, "failed");
    refused::<Outcome<i64, !>>(&table, "gave_up");
    refused::<Bare<i64, !>>(&table, "list");
    refused::<Bare<i64, !>>(&table, "object");
    refused::<Vec<!>>(&table, "list");
}

#[test]
fn an_accessor_of_an_enum_with_no_variant_reads_the_tag_that_it_finds() {
    let table = table_of([
        ("external", object([("Some", int(1))])),
        ("internal", object([("kind", text("Some"))])),
    ]);
    let r = table.read().unwrap();
    let w = table.write().unwrap();

    // The accessor reads a tag, whichever one, as that of any enum does: the value there is that of another type.
    let external: ArborNever<'_> = r.fetch("external").unwrap().unwrap();
    let internal: ArborNeverInternalMut<'_> = w.fetch_mut("internal").unwrap().unwrap();

    assert_eq!(external.variant().unwrap(), "Some");
    assert_eq!(internal.variant().unwrap(), "Some");

    let untagged: ArborNeverUntagged<'_> = r.fetch("external").unwrap().unwrap();
    assert_matches!(untagged.variant(), Err(AdbError::CannotAccess(_)));
}

#[test]
fn an_accessor_of_the_never_type_reads_no_value() {
    let table = table_of([("report", object([("warning", int(1))]))]);
    let r = table.read().unwrap();

    // The warning there is that of a report of another type, whose steps may fail.
    let report: ArborReport<'_, !> = r.fetch("report").unwrap().unwrap();
    let warning = report.warning().get().unwrap().unwrap();

    assert_matches!(warning.get(), Err(AdbError::TypeMismatch { .. }));
}

#[test]
fn the_descriptor_of_an_enum_with_no_variant_holds_none() {
    assert_eq!(ArborNeverDesc::TYPE_NAME, "Never");
    assert!(ArborNeverDesc::VARIANTS.is_empty());
    assert!(ArborNeverUntaggedDesc::VARIANTS.is_empty());
}
