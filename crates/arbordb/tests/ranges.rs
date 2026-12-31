//! The ranges of the standard library as `AData`: `Range<T>`, `RangeInclusive<T>`, `RangeFrom<T>` and `RangeTo<T>`.
//!
//! Each is stored as an object that holds its bounds, at the names `start` and `end`, or the one that it has,
//! as a derived struct with these fields is, and does all that such a struct does:
//!
//! - it loads from an object that holds more than its bounds, and stores them into the one that it finds;
//! - its bounds may stand among the fields of the struct that holds it (`#[arbor(flatten)]`);
//! - the column of an index goes to one of them (`columns(period.start)`);
//! - where they may all be missing, it needs an object all the same, or nothing (`missing_parts.rs`).
//!
//! What each of them makes of a vnode of another kind is told in `unexpected_vnodes.rs`,
//! what it leaves of the vnode that it is stored over, in `overwritten_vnodes.rs`,
//! and what one that leads back to itself does where nothing stands, in `loads_that_come_back.rs`.
//! The columns and the fields beside a range that fail to compile are the cases `index/ranges.rs`
//! and `names/flattened_range.rs` of `tests/ui`.

use std::{
    assert_matches,
    collections::BTreeMap,
    fmt::Debug,
    ops::{Range, RangeFrom, RangeInclusive, RangeTo},
    sync::Arc,
};

use arbordb::{
    access::MemTree,
    data::{encodes_as_stored, AFlatten, AIdentifiable, AMut, Interval, IntervalMut, Scalar},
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

/// The object that holds `fields`.
fn object<const N: usize>(fields: [(&str, Value); N]) -> Value {
    Value::Node(
        fields
            .into_iter()
            .map(|(name, value)| (String::from(name), value))
            .collect(),
    )
}

/// The object that holds the two bounds of a range.
fn bounds(start: Value, end: Value) -> Value {
    object([("start", start), ("end", end)])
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

/// Asserts that `value` loads as `typed`, whatever it was stored from.
#[track_caller]
fn assert_loads<T: AData + Debug + PartialEq>(w: &WriteTxn, value: &Value, typed: T) {
    w.store_value("v", value).unwrap();

    assert_eq!(w.load::<T>("v").unwrap(), Some(typed));
}

/// The message of the error with which `value` fails to load as a `T`.
#[track_caller]
fn refusal<T: AData + Debug>(w: &WriteTxn, value: &Value) -> String {
    w.store_value("v", value).unwrap();

    w.load::<T>("v").unwrap_err().to_string()
}

#[test]
fn a_range_is_stored_as_an_object_that_holds_the_bounds_that_it_has() {
    let table = table();
    let w = table.write().unwrap();

    assert_round_trips(&w, 2_i64..5, &bounds(int(2), int(5)));
    assert_round_trips(&w, 2_i64..=5, &bounds(int(2), int(5)));
    assert_round_trips(&w, 2_i64.., &object([("start", int(2))]));
    assert_round_trips(&w, ..5_i64, &object([("end", int(5))]));

    // Whatever its bounds: those of an empty range, of any type, or ranges themselves.
    let null = Value::Leaf(Scalar::Null);
    assert_round_trips(
        &w,
        Range {
            start: 5_i64,
            end:   2,
        },
        &bounds(int(5), int(2)),
    );
    assert_round_trips(&w, None..Some(5_i64), &bounds(null.clone(), int(5)));
    assert_round_trips(
        &w,
        vec![1_i64]..vec![],
        &bounds(Value::List(vec![int(1)]), Value::new_empty_list()),
    );
    assert_round_trips(
        &w,
        (1_i64..2)..=(3..4),
        &bounds(bounds(int(1), int(2)), bounds(int(3), int(4))),
    );

    // Wherever it stands.
    assert_round_trips(
        &w,
        vec![Some(1_i64..), None],
        &Value::List(vec![object([("start", int(1))]), null]),
    );
    assert_round_trips(
        &w,
        BTreeMap::from([(String::from("a"), ..1_i64)]),
        &object([("a", object([("end", int(1))]))]),
    );
}

#[test]
fn a_range_loads_from_any_object_that_holds_its_bounds() {
    let table = table();
    let w = table.write().unwrap();

    // Nothing stored tells one range from another, nor from a struct or a map with these fields.
    let stored = object([("end", int(5)), ("start", int(2)), ("step", int(1))]);
    for value in [bounds(int(2), int(5)), stored] {
        assert_loads(&w, &value, 2_i64..5);
        assert_loads(&w, &value, 2_i64..=5);
        assert_loads(&w, &value, 2_i64..);
        assert_loads(&w, &value, ..5_i64);
    }

    // It needs each bound that it has.
    let (start, end) = (object([("start", int(2))]), object([("end", int(5))]));
    let (no_start, no_end) = ("path not found: start", "path not found: end");

    assert_eq!(refusal::<Range<i64>>(&w, &start), no_end);
    assert_eq!(refusal::<Range<i64>>(&w, &end), no_start);
    assert_eq!(refusal::<RangeInclusive<i64>>(&w, &start), no_end);
    assert_eq!(refusal::<RangeInclusive<i64>>(&w, &end), no_start);
    assert_eq!(refusal::<RangeFrom<i64>>(&w, &end), no_start);
    assert_eq!(refusal::<RangeTo<i64>>(&w, &start), no_end);
    assert_eq!(
        refusal::<Range<u8>>(&w, &bounds(int(2), int(5))),
        "type mismatch: expected u8, found i64"
    );
}

#[test]
fn the_accessors_of_a_range_open_the_bounds_that_it_has_and_read_the_whole_of_it() {
    let table = table();

    {
        let w = table.write().unwrap();
        w.store("both", &(2_i64..5)).unwrap();
        w.store("inclusive", &(vec![1_i64]..=vec![2])).unwrap();
        w.store("from", &(2_i64..)).unwrap();
        w.store("to", &(..5_i64)).unwrap();

        {
            let both: IntervalMut<'_, Range<i64>> = w.fetch_mut("both").unwrap().unwrap();
            assert_eq!(both.start().get().unwrap(), 2);
            both.start().set(&3).unwrap();
            both.end().set(&9).unwrap();
            assert_eq!(both.get().unwrap(), 3..9);
            assert_eq!(both.path(), &VPath::root());

            let inclusive: IntervalMut<'_, RangeInclusive<Vec<i64>>> = w.fetch_mut("inclusive").unwrap().unwrap();
            inclusive.start().push(&4).unwrap();
            inclusive.end().push(&6).unwrap();
            assert_eq!(inclusive.get().unwrap(), vec![1, 4]..=vec![2, 6]);

            let from: IntervalMut<'_, RangeFrom<i64>> = w.fetch_mut("from").unwrap().unwrap();
            from.start().set(&-1).unwrap();
            assert_eq!(from.get().unwrap(), -1..);

            let to: IntervalMut<'_, RangeTo<i64>> = w.fetch_mut("to").unwrap().unwrap();
            to.end().set(&-1).unwrap();
            assert_eq!(to.get().unwrap(), ..-1);
        }

        w.commit().unwrap();
    }

    let r = table.read().unwrap();
    let both: Interval<'_, Range<i64>> = r.fetch("both").unwrap().unwrap();
    assert_eq!(both.start().get().unwrap(), 3);
    assert_eq!(both.end().get().unwrap(), 9);
    assert_eq!(both.get().unwrap(), 3..9);
    assert_eq!(both.path(), &VPath::root());
    assert_eq!(both.end().path().to_string(), "end");

    let inclusive: Interval<'_, RangeInclusive<Vec<i64>>> = r.fetch("inclusive").unwrap().unwrap();
    assert_eq!(inclusive.start().get(1).unwrap().unwrap().get().unwrap(), 4);
    assert_eq!(inclusive.end().len().unwrap(), 2);
    assert_eq!(inclusive.get().unwrap(), vec![1, 4]..=vec![2, 6]);

    let from: Interval<'_, RangeFrom<i64>> = r.fetch("from").unwrap().unwrap();
    assert_eq!(from.start().get().unwrap(), -1);
    assert_eq!(from.get().unwrap(), -1..);

    let to: Interval<'_, RangeTo<i64>> = r.fetch("to").unwrap().unwrap();
    assert_eq!(to.end().get().unwrap(), -1);
    assert_eq!(to.get().unwrap(), ..-1);
}

#[test]
fn an_accessor_sets_the_bounds_of_a_range_in_one_write() {
    let table = table();

    // No two slots have the same bounds.
    let columns = ["start", "end"].map(|bound| IndexColumn::asc(VPath::parse(bound).unwrap()));
    table
        .create_index(&IndexDef::new(
            String::from("by_bounds"),
            String::from("slots/*"),
            columns.to_vec(),
            true,
        ))
        .unwrap();

    let w = table.write().unwrap();
    for (path, slot) in [
        ("slots/moved", 1_i64..5),
        ("slots/start", 2..5),
        ("slots/end", 1..6),
        ("slots/taken", 7..9),
    ] {
        w.store(path, &slot).unwrap();
    }

    {
        // Whichever of its bounds changes first, the slot would have those of another one on the way.
        let moved: IntervalMut<'_, Range<i64>> = w.fetch_mut("slots/moved").unwrap().unwrap();
        assert_matches!(moved.start().set(&2), Err(AdbError::UniqueViolation { .. }));
        assert_matches!(moved.end().set(&6), Err(AdbError::UniqueViolation { .. }));

        moved.set(&(2..6)).unwrap();
        assert_eq!(moved.get().unwrap(), 2..6);
        assert_eq!(
            w.find::<Range<i64>>("by_bounds", &[Scalar::I64(2), Scalar::I64(6)])
                .unwrap(),
            [moved.get().unwrap()]
        );

        // A refused one leaves the bounds as they were.
        assert_matches!(moved.set(&(7..9)), Err(AdbError::UniqueViolation { .. }));
        assert_eq!(moved.get().unwrap(), 2..6);

        // The other ranges have such a `set`, which leaves the bound that they do not have.
        let inclusive: IntervalMut<'_, RangeInclusive<i64>> = w.fetch_mut("slots/moved").unwrap().unwrap();
        inclusive.set(&(10..=20)).unwrap();

        let from: IntervalMut<'_, RangeFrom<i64>> = w.fetch_mut("slots/moved").unwrap().unwrap();
        from.set(&(11..)).unwrap();
        assert_eq!(moved.get().unwrap(), 11..20);

        let to: IntervalMut<'_, RangeTo<i64>> = w.fetch_mut("slots/moved").unwrap().unwrap();
        to.set(&(..21)).unwrap();
        assert_eq!(moved.get().unwrap(), 11..21);
    }

    w.commit().unwrap();
    assert!(table.check_index("by_bounds").unwrap().is_sound());
}

// A tree in memory, which serves this thread alone, behind the `Arc` that an accessor holds.
#[allow(clippy::arc_with_non_send_sync)]
#[test]
fn an_accessor_puts_a_range_in_place_of_a_vnode_of_any_kind() {
    // Through a writer other than that of `fetch_mut`, which makes its writes one at a time.
    for before in [
        Value::new_empty_node(),
        int(1),
        Value::List(vec![int(1)]),
        bounds(object([("a", int(1))]), Value::List(vec![int(1)])),
    ] {
        let tree = Arc::new(MemTree::from(before));
        let range: IntervalMut<'_, Range<i64>> = AMut::open(tree.clone(), VPath::root());

        range.set(&(3..9)).unwrap();
        assert_eq!(range.get().unwrap(), 3..9);
        assert_eq!(tree.to_value(), bounds(int(3), int(9)));
    }

    // Through that of `fetch_mut`, at an element of a list, which stays in its place.
    let table = table();
    let w = table.write().unwrap();
    w.store("v", &vec![Some(1_i64..2), None, Some(5..6)]).unwrap();

    {
        let ranges: <Vec<Range<i64>> as AData>::Mut<'_> = w.fetch_mut("v").unwrap().unwrap();
        ranges.get(1).unwrap().unwrap().set(&(3..4)).unwrap();
    }

    assert_eq!(w.load("v").unwrap(), Some(vec![1_i64..2, 3..4, 5..6]));
}

/// What `AData` stores for a range is what Serde does: each API loads the values of the other.
#[cfg(feature = "serde")]
#[test]
fn a_range_is_stored_alike_through_adata_and_through_serde() {
    let table = table();
    let w = table.write().unwrap();

    macro_rules! assert_alike {
        ($($range:expr),+ $(,)?) => {$({
            let range = $range;
            w.store("typed", &range).unwrap();
            w.store_serde_value("serde", &range).unwrap();

            assert_eq!(w.load_value("typed").unwrap(), w.load_value("serde").unwrap());
            assert_eq!(w.load("serde").unwrap().as_ref(), Some(&range));
            assert_eq!(w.load_serde_value("typed").unwrap().as_ref(), Some(&range));
        })+};
    }

    assert_alike!(2_i64..5, 2_i64..=5, 2_i64.., ..5_i64, Some(vec![1_u8])..None);
}

/// The object of a struct that flattens a range holds its bounds, whichever the range.
#[test]
fn a_range_is_flattened_as_a_struct_is() {
    fn assert_flattens<T: AFlatten>() {}

    assert_flattens::<Range<i64>>();
    assert_flattens::<RangeInclusive<Vec<i64>>>();
    assert_flattens::<Box<RangeFrom<i64>>>();
    assert_flattens::<RangeTo<Option<i64>>>();
}

/// The types that the derive reads: structs with the bounds of a range for fields, and types that hold ranges.
#[cfg(feature = "derive")]
mod derived {
    use super::*;

    /// The bounds of a `Range<T>`, or of a `RangeInclusive<T>`, in the order in which a range tells them.
    #[derive(AData, Clone, Debug, PartialEq)]
    struct Ends<T> {
        end:   T,
        start: T,
    }

    /// That of a `RangeFrom<T>`.
    #[derive(AData, Clone, Debug, PartialEq)]
    struct Start<T> {
        start: T,
    }

    /// That of a `RangeTo<T>`.
    #[derive(AData, Clone, Debug, PartialEq)]
    struct End<T> {
        end: T,
    }

    /// What `T` tells the derive of a type that holds it, or that flattens it.
    fn told<T: AFlatten>() -> String {
        let names = ["end", "start", "step"].map(|name| (T::NAMES.holds(name), T::NAMES.has_alias(name)));
        let load = (
            T::COMES_BACK,
            T::MAY_BE_MISSING,
            T::MAY_BE_MISSING_OR_DELEGATED,
            T::MAY_NOT_END,
        );

        format!("{:?}, {names:?}, {load:?}", (T::STORED, T::STORED_OR_DELEGATED))
    }

    /// Asserts that each range of `T` tells the derive the same as the derived struct of its bounds.
    #[track_caller]
    fn assert_told_alike<T: AData>() {
        assert_eq!(told::<Range<T>>(), told::<Ends<T>>());
        assert_eq!(told::<RangeInclusive<T>>(), told::<Ends<T>>());
        assert_eq!(told::<RangeFrom<T>>(), told::<Start<T>>());
        assert_eq!(told::<RangeTo<T>>(), told::<End<T>>());
    }

    /// Asserts that `range` and `derived`, the struct of its bounds, are stored as the same bytes,
    /// and that each loads from what the other stored.
    #[track_caller]
    fn assert_same<R: AData + Debug + PartialEq, D: AData + Debug + PartialEq>(w: &WriteTxn, range: R, derived: D) {
        w.store("range", &range).unwrap();
        w.store("derived", &derived).unwrap();

        // The bytes of each are those of the value that its `store` builds: equal values have the same ones.
        assert!(encodes_as_stored(&range).unwrap() && encodes_as_stored(&derived).unwrap());
        assert_eq!(w.load_value("range").unwrap(), w.load_value("derived").unwrap());

        assert_eq!(w.load::<R>("derived").unwrap(), Some(range));
        assert_eq!(w.load::<D>("range").unwrap(), Some(derived));
    }

    #[test]
    fn a_range_does_what_the_derived_struct_of_its_bounds_does() {
        assert_told_alike::<i64>();
        assert_told_alike::<Option<i64>>();
        assert_told_alike::<Vec<Option<i64>>>();
        assert_told_alike::<Box<i64>>();
        assert_told_alike::<Option<Box<i64>>>();
        assert_told_alike::<Ends<i64>>();
        assert_told_alike::<Range<Option<i64>>>();

        let table = table();
        let w = table.write().unwrap();
        assert_same(
            &w,
            2_i64..5,
            Ends {
                end:   5_i64,
                start: 2,
            },
        );
        assert_same(
            &w,
            String::from("a")..=String::from("b"),
            Ends {
                end:   String::from("b"),
                start: String::from("a"),
            },
        );
        assert_same(
            &w,
            None::<i64>..,
            Start {
                start: None::<i64>,
            },
        );
        assert_same(
            &w,
            ..vec![1_i64, 2],
            End {
                end: vec![1_i64, 2],
            },
        );

        // What each of them loads from a value, or the error of the one that fails.
        macro_rules! loaded {
            ($type:ty, $loaded:pat => $parts:expr) => {
                w.load::<$type>("v")
                    .map(|loaded| {
                        let $loaded = loaded.unwrap();

                        $parts
                    })
                    .map_err(|error| error.to_string())
            };
        }

        for value in [
            bounds(int(2), int(5)),
            object([("a", int(1)), ("end", int(5)), ("start", int(2)), ("z", int(1))]),
            object([("start", int(2))]),
            object([("end", int(5))]),
            object([]),
            bounds(int(2), Value::List(vec![])),
            bounds(Value::Leaf(Scalar::U8(1)), int(5)),
            int(1),
            Value::List(vec![int(1), int(2)]),
        ] {
            w.store_value("v", &value).unwrap();

            let ends = loaded!(Ends<i64>, ends => (ends.start, ends.end));
            assert_eq!(loaded!(Range<i64>, range => (range.start, range.end)), ends);
            assert_eq!(loaded!(RangeInclusive<i64>, range => range.into_inner()), ends);
            assert_eq!(
                loaded!(RangeFrom<i64>, range => range.start),
                loaded!(Start<i64>, held => held.start)
            );
            assert_eq!(
                loaded!(RangeTo<i64>, range => range.end),
                loaded!(End<i64>, held => held.end)
            );

            // Where the bounds may be missing, each looks at its own vnode.
            assert_eq!(
                loaded!(Range<Option<i64>>, range => (range.start, range.end)),
                loaded!(Ends<Option<i64>>, ends => (ends.start, ends.end))
            );
        }
    }

    /// A stay, whose period stands among its own fields.
    #[derive(AData, Clone, Debug, PartialEq)]
    #[arbor(index(name = "by_start", columns(period.start)))]
    #[arbor(index(name = "by_room", columns(room, period.end desc), unique))]
    struct Stay {
        room:   String,
        #[arbor(flatten)]
        period: Range<i64>,
        guests: Vec<String>,
    }

    /// The stay of `guest` in `room`, over `period`.
    fn stay(room: &str, period: Range<i64>, guest: &str) -> Stay {
        Stay {
            room: String::from(room),
            period,
            guests: vec![String::from(guest)],
        }
    }

    #[test]
    fn the_bounds_of_a_flattened_range_stand_among_the_fields_of_the_struct_that_holds_it() {
        let table = table();
        table.create_indexes::<Stay>("*").unwrap();

        let w = table.write().unwrap();
        let first = stay("12", 3..8, "Ada");
        w.store("a", &first).unwrap();
        w.store("b", &stay("12", 8..9, "Bob")).unwrap();
        w.store("c", &stay("7", 1..2, "Cid")).unwrap();

        let text = |text: &str| Value::Leaf(Scalar::Str(String::from(text)));
        assert_eq!(
            w.load_value("a").unwrap(),
            Some(object([
                ("end", int(8)),
                ("guests", Value::List(vec![text("Ada")])),
                ("room", text("12")),
                ("start", int(3)),
            ]))
        );
        assert_eq!(w.load("a").unwrap(), Some(first));

        // Each column reads the bound where it stands.
        let starts = |index: &str| {
            let stays: Vec<Stay> = w.find(index, &[]).unwrap();

            stays.into_iter().map(|stay| stay.period.start).collect::<Vec<_>>()
        };
        assert_eq!(starts("by_start"), [1, 3, 8]);
        assert_eq!(starts("by_room"), [8, 3, 1]);

        // Its accessors are opened on the object of the struct, whose other fields a `set` leaves.
        let read: ArborStay<'_> = w.fetch("a").unwrap().unwrap();
        assert_eq!(read.period().path(), &VPath::root());
        assert_eq!(read.period().end().get().unwrap(), 8);
        assert_eq!(read.period().get().unwrap(), 3..8);

        let write: ArborStayMut<'_> = w.fetch_mut("a").unwrap().unwrap();
        write.period_mut().set(&(4..7)).unwrap();
        assert_eq!(w.load("a").unwrap(), Some(stay("12", 4..7, "Ada")));
        assert_eq!(starts("by_start"), [1, 4, 8]);

        // The unique index refuses the end of another stay in the room, and the stay is as it was.
        assert_matches!(write.period_mut().set(&(5..9)), Err(AdbError::UniqueViolation { .. }));
        assert_eq!(w.load("a").unwrap(), Some(stay("12", 4..7, "Ada")));
    }

    /// A place that a trip leaves from, or goes to.
    #[derive(AData, Clone, Debug, PartialEq)]
    struct Stop {
        city: String,
    }

    /// The stop at `city`.
    fn stop(city: &str) -> Stop {
        Stop {
            city: String::from(city),
        }
    }

    /// A fare, with an index on a bound of each of its ranges.
    #[derive(AData, Clone, Debug, PartialEq)]
    #[arbor(index(name = "by_days", columns(days.start, days.end desc)))]
    #[arbor(index(name = "by_nights", columns(nights.end)))]
    #[arbor(index(name = "by_since", columns(since.start)))]
    #[arbor(index(name = "by_until", columns(until.end)))]
    #[arbor(index(name = "by_origin", columns(route.start.city)))]
    struct Fare {
        #[arbor(alias = "stay")]
        days:   Range<i64>,
        nights: Option<RangeInclusive<i64>>,
        since:  Box<RangeFrom<i64>>,
        #[arbor(rename = "upTo")]
        until:  RangeTo<i64>,
        route:  Range<Stop>,
    }

    #[test]
    fn a_column_goes_to_a_bound_of_the_range_that_a_field_holds() {
        let table = table();
        table.create_indexes::<Fare>("*").unwrap();

        let fare = Fare {
            days:   3..8,
            nights: Some(1..=4),
            since:  Box::new(20..),
            until:  ..30,
            route:  stop("Lyon")..stop("Nice"),
        };
        let unbound = Fare {
            nights: None,
            days: 3..9,
            ..fare.clone()
        };

        let w = table.write().unwrap();
        w.store("a", &fare).unwrap();
        w.store("b", &unbound).unwrap();

        let (int, text) = (Scalar::I64, |text: &str| Scalar::Str(String::from(text)));

        for (index, column, paths, value) in [
            ("by_days", 0, "days/start, days, stay/start", int(3)),
            ("by_days", 1, "days/end, days, stay/end", int(8)),
            ("by_nights", 0, "nights/end", int(4)),
            ("by_since", 0, "since/start", int(20)),
            ("by_until", 0, "upTo/end", int(30)),
            ("by_origin", 0, "route/start/city", text("Lyon")),
        ] {
            let def = table.index_def(index).unwrap().unwrap();
            let read = &def.columns()[column];
            let all: Vec<String> = [read.path()]
                .into_iter()
                .chain(read.aliases())
                .map(VPath::to_string)
                .collect();

            assert_eq!(all.join(", "), paths, "{index}, column {column}");
            assert_eq!(
                w.get("a", read.path()).unwrap(),
                Some(value),
                "{index}, column {column}"
            );
        }

        // The accessor of the type reaches these vnodes through the same fields.
        let read: ArborFare<'_> = w.fetch("a").unwrap().unwrap();
        assert_eq!(read.route().start().city().path().to_string(), "route/start/city");
        assert_eq!(read.since().start().path().to_string(), "since/start");
        assert_eq!(read.until().end().path().to_string(), "upTo/end");

        // The later end of two stays that begin the same day comes first, and no nights are indexed under `Null`.
        assert_eq!(
            w.find::<Fare>("by_days", &[int(3)]).unwrap(),
            [unbound.clone(), fare.clone()]
        );
        assert_eq!(w.find::<Fare>("by_nights", &[int(4)]).unwrap(), [fare]);
        assert_eq!(w.find::<Fare>("by_nights", &[Scalar::Null]).unwrap(), [unbound]);
    }

    /// A window over what orders its rows, with an index on where it begins:
    /// whether a column may hold its bounds is known once its parameter is.
    #[derive(AData, Clone, Debug, PartialEq)]
    #[arbor(index(name = "by_start", columns(rows.start)))]
    struct Window<T> {
        name: String,
        #[arbor(flatten)]
        rows: RangeInclusive<T>,
    }

    #[test]
    fn a_generic_struct_flattens_a_range_of_its_parameter_and_declares_an_index_on_its_bound() {
        let table = table();
        table.create_indexes::<Window<String>>("*").unwrap();

        let window = Window {
            name: String::from("first"),
            rows: String::from("a")..=String::from("f"),
        };

        let w = table.write().unwrap();
        w.store("a", &window).unwrap();

        assert_eq!(
            w.find::<Window<String>>("by_start", &[Scalar::Str(String::from("a"))])
                .unwrap(),
            [window]
        );
    }

    /// An offer, whose dates stand beside its tag.
    #[derive(AData, Clone, Debug, PartialEq)]
    #[arbor(tag = "kind")]
    enum Offer {
        Dated {
            #[arbor(flatten)]
            dates: Range<i64>,
            price: i64,
        },
        Always,
    }

    #[test]
    fn a_range_is_flattened_in_a_variant_beside_its_tag() {
        let table = table();
        let w = table.write().unwrap();
        let text = |text: &str| Value::Leaf(Scalar::Str(String::from(text)));

        let dated = Offer::Dated {
            dates: 3..8,
            price: 90,
        };

        assert_round_trips(
            &w,
            dated,
            &object([
                ("end", int(8)),
                ("kind", text("Dated")),
                ("price", int(90)),
                ("start", int(3)),
            ]),
        );
        assert_round_trips(&w, Offer::Always, &object([("kind", text("Always"))]));
    }

    /// A slot, told by its shape alone: each variant is tried in turn, a range before one that lacks a bound of it.
    #[derive(AData, Clone, Debug, PartialEq)]
    #[arbor(untagged)]
    enum Slot {
        Within(Range<i64>),
        Since(RangeFrom<i64>),
        Until(RangeTo<i64>),
        Named(RangeInclusive<String>),
        At(i64),
        Among(Vec<i64>),
    }

    #[test]
    fn an_untagged_enum_tells_its_ranges_by_the_bounds_that_they_have() {
        let table = table();
        let w = table.write().unwrap();

        let named = String::from("a")..=String::from("f");
        let slots = vec![
            Slot::Within(3..8),
            Slot::Since(3..),
            Slot::Until(..8),
            Slot::Named(named),
            Slot::At(5),
            Slot::Among(vec![3, 8]),
        ];

        w.store("v", &slots).unwrap();
        assert_eq!(w.load("v").unwrap(), Some(slots));
    }
}
