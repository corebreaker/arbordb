//! `Result<T, E>` and `Bound<T>` as `AData`: each is stored as an object of one entry,
//! which holds, at the name of its variant, what that variant does.
//!
//! It is what the derive makes of an enum with these variants, and each does all that such an enum does:
//!
//! - it loads from the variant that its object names, and from no other;
//! - it takes the place of the vnode that it is stored over, whole (`overwritten_vnodes.rs`);
//! - it needs that object, even where what its variants hold may be missing (`missing_parts.rs`).
//!
//! What each of them makes of a vnode of another kind is told in `unexpected_vnodes.rs`.
//! An index column that goes to one of them, or through it, fails to compile, and so does a field that flattens one:
//! they are in the cases `index/scalars.rs`, `index/nested_fields.rs` and `flatten/enum.rs` of `tests/ui`.

use std::{
    assert_matches,
    collections::BTreeMap,
    fmt::Debug,
    ops::{Bound, Range},
    sync::Arc,
};

use arbordb::{
    access::MemTree,
    data::{encodes_as_stored, AIdentifiable, AMut, Scalar, Tagged, TaggedMut},
    index::{IndexColumn, IndexDef},
    path::VPath,
    txn::WriteTxn,
    AData,
    AdbError,
    ArborDb,
    Table,
    Value,
};

/// An empty table of a new database.
fn table() -> Table {
    ArborDb::create_in_memory().unwrap().open_table("t").unwrap()
}

/// A leaf that holds an integer.
fn int(value: i64) -> Value {
    Value::Leaf(Scalar::I64(value))
}

/// A leaf that holds a text.
fn text(value: &str) -> Value {
    Value::Leaf(Scalar::Str(String::from(value)))
}

/// The object that holds `fields`.
fn object<const N: usize>(fields: [(&str, Value); N]) -> Value {
    Value::Node(
        fields
            .into_iter()
            .map(|(name, value)| (String::from(name), value))
            .collect(),
    )
}

/// Asserts that `typed` is stored as `value`, by its `store` and by the bytes that it writes straight away,
/// then loads back from it.
#[track_caller]
fn assert_round_trips<T: AData + Debug + PartialEq>(w: &WriteTxn, typed: T, value: &Value) {
    w.store("v", &typed).unwrap();

    assert_eq!(w.load_value("v").unwrap().as_ref(), Some(value));
    assert!(encodes_as_stored(&typed).unwrap());
    assert_eq!(w.load::<T>("v").unwrap(), Some(typed));
}

/// The message of the error with which `value` fails to load as a `T`.
#[track_caller]
fn refusal<T: AData + Debug>(w: &WriteTxn, value: &Value) -> String {
    w.store_value("v", value).unwrap();

    w.load::<T>("v").unwrap_err().to_string()
}

#[test]
fn a_result_is_stored_as_an_object_that_holds_its_value_or_its_error_at_the_name_of_its_variant() {
    let table = table();
    let w = table.write().unwrap();
    let null = || Value::Leaf(Scalar::Null);

    assert_round_trips(&w, Ok::<_, String>(5_i64), &object([("Ok", int(5))]));
    assert_round_trips(&w, Err::<i64, _>(String::from("no")), &object([("Err", text("no"))]));

    // Whatever each holds: nothing at all, which leaves its name to tell the variant, or another result.
    assert_round_trips(&w, Ok::<_, i64>(()), &object([("Ok", null())]));
    assert_round_trips(&w, Err::<i64, Option<i64>>(None), &object([("Err", null())]));
    assert_round_trips(
        &w,
        Ok::<_, !>(vec![1_i64]),
        &object([("Ok", Value::List(vec![int(1)]))]),
    );
    assert_round_trips(
        &w,
        Ok::<Result<i64, i64>, ()>(Err(5)),
        &object([("Ok", object([("Err", int(5))]))]),
    );

    // Wherever it stands.
    assert_round_trips(
        &w,
        vec![Some(Ok(1_i64)), None, Some(Err(2_i64))],
        &Value::List(vec![object([("Ok", int(1))]), null(), object([("Err", int(2))])]),
    );
    assert_round_trips(
        &w,
        BTreeMap::from([(String::from("a"), Err::<i64, _>(1_i64))]),
        &object([("a", object([("Err", int(1))]))]),
    );
}

#[test]
fn a_bound_is_stored_as_an_object_that_names_its_variant_whether_that_one_holds_a_value_or_not() {
    let table = table();
    let w = table.write().unwrap();
    let null = || Value::Leaf(Scalar::Null);

    assert_round_trips(&w, Bound::Included(5_i64), &object([("Included", int(5))]));
    assert_round_trips(&w, Bound::Excluded(5_i64), &object([("Excluded", int(5))]));
    assert_round_trips(&w, Bound::<i64>::Unbounded, &object([("Unbounded", null())]));
    assert_round_trips(
        &w,
        Bound::<Option<i64>>::Included(None),
        &object([("Included", null())]),
    );

    // A pair of them is a range, whatever its ends.
    assert_round_trips(
        &w,
        (Bound::Excluded(String::from("a")), Bound::<String>::Unbounded),
        &Value::List(vec![object([("Excluded", text("a"))]), object([("Unbounded", null())])]),
    );
}

#[test]
fn a_result_or_a_bound_loads_from_the_variant_that_its_object_names_and_from_no_other() {
    let table = table();
    let w = table.write().unwrap();

    // A value that no variant takes, or none of whose names tells one.
    for (value, result, bound) in [
        (
            object([]),
            "no variant takes the value at ''",
            "no variant takes the value at ''",
        ),
        (
            object([("ok", int(5))]),
            "no variant takes the value at '', tagged 'ok'",
            "no variant takes the value at '', tagged 'ok'",
        ),
        (
            object([("Included", int(5))]),
            "no variant takes the value at '', tagged 'Included'",
            "type mismatch: expected str, found i64",
        ),
        (
            object([("Err", int(5))]),
            "type mismatch: expected i32, found i64",
            "no variant takes the value at '', tagged 'Err'",
        ),
    ] {
        assert_eq!(refusal::<Result<i64, i32>>(&w, &value), result, "{value:?}");
        assert_eq!(refusal::<Bound<String>>(&w, &value), bound, "{value:?}");
    }

    // What an `Unbounded` has below its name tells nothing: a unit variant of a derived enum ignores it too.
    w.store_value("v", &object([("Unbounded", int(5))])).unwrap();
    assert_eq!(w.load::<Bound<i64>>("v").unwrap(), Some(Bound::Unbounded));

    // The error of a type that has no value is never there to load.
    assert_eq!(
        refusal::<Result<i64, !>>(&w, &object([("Err", int(5))])),
        "unexpected vnode at 'Err': expected none, as `!` has no value, found leaf"
    );
}

#[test]
fn the_accessors_tell_the_variant_and_open_what_it_holds() {
    type Pages = Result<Vec<i64>, String>;

    let table = table();

    {
        let w = table.write().unwrap();
        w.store("ok", &Pages::Ok(vec![1, 2])).unwrap();
        w.store("err", &Pages::Err(String::from("no"))).unwrap();
        w.store("included", &Bound::Included(5_i64)).unwrap();
        w.store("excluded", &Bound::Excluded(6_i64)).unwrap();
        w.store("unbounded", &Bound::<i64>::Unbounded).unwrap();

        {
            let ok: TaggedMut<'_, Pages> = w.fetch_mut("ok").unwrap().unwrap();
            ok.get().unwrap().ok().unwrap().push(&3).unwrap();
            assert_eq!(ok.path(), &VPath::root());

            let err: TaggedMut<'_, Pages> = w.fetch_mut("err").unwrap().unwrap();
            let reason = err.get().unwrap().err().unwrap();
            assert_eq!(reason.get().unwrap(), "no");
            reason.set(&String::from("never")).unwrap();

            for (path, value, variant) in [
                ("included", 7, Bound::Included(())),
                ("excluded", 8, Bound::Excluded(())),
                ("unbounded", 9, Bound::Unbounded),
            ] {
                let bound: TaggedMut<'_, Bound<i64>> = w.fetch_mut(path).unwrap().unwrap();

                assert_eq!(bound.get().unwrap().map(|held| held.set(&value).unwrap()), variant);
            }
        }

        w.commit().unwrap();
    }

    let r = table.read().unwrap();
    let ok: Tagged<'_, Pages> = r.fetch("ok").unwrap().unwrap();
    let pages = ok.get().unwrap().ok().unwrap();
    assert_eq!(pages.len().unwrap(), 3);
    assert_eq!(pages.path().to_string(), "Ok");
    assert_eq!(ok.path(), &VPath::root());

    let err: Tagged<'_, Pages> = r.fetch("err").unwrap().unwrap();
    assert_eq!(err.get().unwrap().err().unwrap().get().unwrap(), "never");

    // The accessor of what each holds, read in its place.
    let bound = |path: &str| {
        let bound: Tagged<'_, Bound<i64>> = r.fetch(path).unwrap().unwrap();

        bound.get().unwrap().map(|held| held.get().unwrap())
    };
    assert_eq!(bound("included"), Bound::Included(7));
    assert_eq!(bound("excluded"), Bound::Excluded(8));
    assert_eq!(bound("unbounded"), Bound::Unbounded);

    // Neither tells a variant that the object does not name.
    let other: Tagged<'_, Bound<i64>> = r.fetch("ok").unwrap().unwrap();
    assert_matches!(
        other.get().map(drop),
        Err(AdbError::VariantNotFound { tag: Some(tag), .. }) if tag == "Ok"
    );

    let other: Tagged<'_, Pages> = r.fetch("included").unwrap().unwrap();
    assert_matches!(
        other.get().map(drop),
        Err(AdbError::VariantNotFound { tag: Some(tag), .. }) if tag == "Included"
    );
}

#[test]
fn an_accessor_puts_a_variant_in_place_of_another_one_in_one_write() {
    type Slot = Result<Range<i64>, String>;

    let table = table();

    // No two slots have the same bounds. One that failed has none, and an index takes any number of them.
    let columns = ["Ok/start", "Ok/end"].map(|bound| IndexColumn::asc(VPath::parse(bound).unwrap()));
    table
        .create_index(&IndexDef::new(
            String::from("by_bounds"),
            String::from("slots/*"),
            columns.to_vec(),
            true,
        ))
        .unwrap();

    let w = table.write().unwrap();
    let failed = || Slot::Err(String::from("no room"));
    w.store("slots/moved", &Slot::Ok(1..5)).unwrap();
    w.store("slots/taken", &Slot::Ok(7..9)).unwrap();
    w.store("slots/failed", &failed()).unwrap();

    {
        let moved: TaggedMut<'_, Slot> = w.fetch_mut("slots/moved").unwrap().unwrap();

        // A refused write leaves the variant as it was, rather than nothing in its place, or a part of the new one.
        for before in [Slot::Ok(1..5), failed(), Slot::Ok(2..6)] {
            moved.set(&before).unwrap();
            assert_matches!(moved.set(&Ok(7..9)), Err(AdbError::UniqueViolation { .. }));
            assert_eq!(w.load("slots/moved").unwrap(), Some(before));
        }

        assert_eq!(
            w.find::<Slot>("by_bounds", &[Scalar::I64(2), Scalar::I64(6)]).unwrap(),
            [Slot::Ok(2..6)]
        );

        // Nothing of the one that it replaces is left beside it.
        moved.set(&failed()).unwrap();
        assert_eq!(
            w.load_value("slots/moved").unwrap(),
            Some(object([("Err", text("no room"))]))
        );
    }

    w.commit().unwrap();
    assert!(table.check_index("by_bounds").unwrap().is_sound());
}

// A tree in memory, which serves this thread alone, behind the `Arc` that an accessor holds.
#[allow(clippy::arc_with_non_send_sync)]
#[test]
fn an_accessor_puts_a_variant_in_place_of_a_vnode_of_any_kind() {
    // Through a writer other than that of `fetch_mut`, which makes its writes one at a time.
    for before in [
        Value::new_empty_node(),
        int(1),
        Value::List(vec![int(1)]),
        object([("Excluded", object([("a", int(1))])), ("Included", int(1))]),
    ] {
        let tree = Arc::new(MemTree::from(before));
        let bound: TaggedMut<'_, Bound<i64>> = AMut::open(tree.clone(), VPath::root());

        bound.set(&Bound::Excluded(9)).unwrap();
        assert_eq!(tree.to_value(), object([("Excluded", int(9))]));

        bound.set(&Bound::Unbounded).unwrap();
        assert_eq!(tree.to_value(), object([("Unbounded", Value::Leaf(Scalar::Null))]));
    }

    // Through that of `fetch_mut`, at an element of a list, which stays in its place.
    let table = table();
    let w = table.write().unwrap();
    w.store("v", &vec![Some(Ok::<i64, i64>(1)), None, Some(Err(5))])
        .unwrap();

    {
        let results: <Vec<Result<i64, i64>> as AData>::Mut<'_> = w.fetch_mut("v").unwrap().unwrap();
        results.get(1).unwrap().unwrap().set(&Err(3)).unwrap();
        results.get(2).unwrap().unwrap().set(&Ok(4)).unwrap();
    }

    assert_eq!(w.load("v").unwrap(), Some(vec![Ok::<i64, i64>(1), Err(3), Ok(4)]));
}

/// What `AData` stores for a variant that holds a value is what Serde does: each API loads the values of the other.
/// Serde stores one that holds nothing as its name, which no variant of `AData` loads from, a derived one included,
/// but reads the object of `AData` all the same.
#[cfg(feature = "serde")]
#[test]
fn a_variant_that_holds_a_value_is_stored_alike_through_adata_and_through_serde() {
    let table = table();
    let w = table.write().unwrap();

    macro_rules! assert_alike {
        ($($value:expr),+ $(,)?) => {$({
            let value = $value;
            w.store("typed", &value).unwrap();
            w.store_serde_value("serde", &value).unwrap();

            assert_eq!(w.load_value("typed").unwrap(), w.load_value("serde").unwrap());
            assert_eq!(w.load("serde").unwrap().as_ref(), Some(&value));
            assert_eq!(w.load_serde_value("typed").unwrap().as_ref(), Some(&value));
        })+};
    }

    assert_alike!(
        Ok::<_, String>(5_i64),
        Err::<i64, _>(String::from("no")),
        Ok::<_, i64>(()),
        Bound::Included(5_i64),
        Bound::Excluded(vec![1_u8]),
    );

    let unbounded = Bound::<i64>::Unbounded;
    w.store("typed", &unbounded).unwrap();
    w.store_serde_value("serde", &unbounded).unwrap();
    assert_eq!(w.load_value("serde").unwrap(), Some(text("Unbounded")));
    assert_eq!(w.load_serde_value("typed").unwrap(), Some(unbounded));
    assert_matches!(
        w.load::<Bound<i64>>("serde"),
        Err(AdbError::UnexpectedNode {
            expected: "object",
            ..
        })
    );
}

/// The types that the derive reads: enums with the same variants, and a struct whose fields are results and bounds.
#[cfg(feature = "derive")]
mod derived {
    use super::*;

    /// The variants of a `Result<Range<i64>, String>`.
    #[derive(AData, Clone, Debug, PartialEq)]
    enum Outcome {
        Ok(Range<i64>),
        Err(String),
    }

    /// Those of a `Bound<Option<i64>>`.
    #[derive(AData, Clone, Debug, PartialEq)]
    enum Limit {
        Included(Option<i64>),
        Excluded(Option<i64>),
        Unbounded,
    }

    /// What `T` tells the derive of a type that holds it.
    fn told<T: AData>() -> String {
        let load = (
            T::COMES_BACK,
            T::MAY_BE_MISSING,
            T::MAY_BE_MISSING_OR_DELEGATED,
            T::MAY_NOT_END,
        );

        format!("{load:?}, {:?}", (T::STORED, T::STORED_OR_DELEGATED))
    }

    /// The values that `D`, a derived enum, has in common with `S`, a type of the standard library:
    /// both store each of them as the same bytes, and load it from what the other stored.
    #[track_caller]
    fn assert_same<S: AData + Debug + PartialEq, D: AData + Debug + PartialEq>(w: &WriteTxn, pairs: &[(S, D)]) {
        for (standard, derived) in pairs {
            w.store("standard", standard).unwrap();
            w.store("derived", derived).unwrap();

            // The bytes of each are those of the value that its `store` builds: equal values have the same ones.
            assert!(encodes_as_stored(standard).unwrap() && encodes_as_stored(derived).unwrap());
            assert_eq!(w.load_value("standard").unwrap(), w.load_value("derived").unwrap());

            assert_eq!(w.load::<S>("derived").unwrap().as_ref(), Some(standard));
            assert_eq!(w.load::<D>("standard").unwrap().as_ref(), Some(derived));
        }
    }

    #[test]
    fn each_is_stored_as_the_derived_enum_of_its_variants_and_loads_from_the_same_values() {
        assert_eq!(told::<Result<Range<i64>, String>>(), told::<Outcome>());
        assert_eq!(told::<Bound<Option<i64>>>(), told::<Limit>());

        let table = table();
        let w = table.write().unwrap();

        assert_same(
            &w,
            &[
                (Ok::<_, String>(1_i64..2), Outcome::Ok(1..2)),
                (Err(String::from("no")), Outcome::Err(String::from("no"))),
            ],
        );
        assert_same(
            &w,
            &[
                (Bound::Included(Some(5_i64)), Limit::Included(Some(5))),
                (Bound::Included(None), Limit::Included(None)),
                (Bound::Excluded(Some(5)), Limit::Excluded(Some(5))),
                (Bound::Unbounded, Limit::Unbounded),
            ],
        );

        // Each refuses what its derived counterpart does, by the same error, and takes the rest for the same variant.
        let range = || object([("start", int(1)), ("end", int(2))]);
        for value in [
            int(1),
            text("Unbounded"),
            Value::new_empty_list(),
            object([]),
            object([("ok", range())]),
            object([("Ok", int(1))]),
            object([("Ok", object([("start", int(1))]))]),
            object([("Err", int(1))]),
            // The first of several names tells the variant.
            object([("Err", text("no")), ("Ok", range())]),
            object([("Abc", int(1)), ("Ok", range()), ("Unbounded", int(1))]),
            object([("Included", text("a"))]),
            object([("Included", range())]),
            object([("Excluded", int(1)), ("Included", int(2))]),
            object([("Unbounded", int(1))]),
            object([("Unbounded", range()), ("Zero", int(1))]),
        ] {
            w.store_value("v", &value).unwrap();

            let result = w
                .load::<Result<Range<i64>, String>>("v")
                .map(|loaded| match loaded.unwrap() {
                    Ok(range) => Outcome::Ok(range),
                    Err(reason) => Outcome::Err(reason),
                });
            assert_eq!(
                result.map_err(|error| error.to_string()),
                w.load::<Outcome>("v")
                    .map(Option::unwrap)
                    .map_err(|error| error.to_string()),
                "{value:?}"
            );

            let bound = w.load::<Bound<Option<i64>>>("v").map(|loaded| match loaded.unwrap() {
                Bound::Included(value) => Limit::Included(value),
                Bound::Excluded(value) => Limit::Excluded(value),
                Bound::Unbounded => Limit::Unbounded,
            });
            assert_eq!(
                bound.map_err(|error| error.to_string()),
                w.load::<Limit>("v")
                    .map(Option::unwrap)
                    .map_err(|error| error.to_string()),
                "{value:?}"
            );
        }
    }

    /// A job, and how it went.
    #[derive(AData, Clone, Debug, PartialEq)]
    #[arbor(index(name = "by_name", columns(name)))]
    struct Job {
        name:   String,
        last:   Result<i64, String>,
        #[arbor(default = "anytime")]
        before: Bound<i64>,
    }

    /// The bound of a job that may run at any time.
    fn anytime() -> Bound<i64> {
        Bound::Unbounded
    }

    #[test]
    fn a_field_holds_one_of_them_as_it_does_any_other_type() {
        let table = table();
        table.create_indexes::<Job>("*").unwrap();

        let job = Job {
            name:   String::from("report"),
            last:   Err(String::from("out of paper")),
            before: Bound::Excluded(9),
        };

        let w = table.write().unwrap();
        w.store("a", &job).unwrap();
        assert_eq!(w.load("a").unwrap().as_ref(), Some(&job));

        let write: ArborJobMut<'_> = w.fetch_mut("a").unwrap().unwrap();
        write.last_mut().set(&Ok(12)).unwrap();
        write.before_mut().set(&Bound::Unbounded).unwrap();

        let read: ArborJob<'_> = w.fetch("a").unwrap().unwrap();
        assert_eq!(read.last().get().unwrap().ok().unwrap().get().unwrap(), 12);
        assert_eq!(read.last().get().unwrap().ok().unwrap().path().to_string(), "last/Ok");
        assert_matches!(read.before().get().map(|bound| bound.map(drop)), Ok(Bound::Unbounded));

        // A value stored before the field existed takes its default, and one that lacks the other fails to load.
        w.store_value(
            "b",
            &object([("last", object([("Ok", int(1))])), ("name", text("backup"))]),
        )
        .unwrap();
        assert_eq!(w.load::<Job>("b").unwrap().unwrap().before, Bound::Unbounded);
        assert_eq!(
            refusal::<Job>(&w, &object([("name", text("backup"))])),
            "path not found: last"
        );
    }
}
