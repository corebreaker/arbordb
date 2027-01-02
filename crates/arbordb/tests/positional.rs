//! A positional struct (`#[arbor(positional)]`) is stored as the list of its fields, in declaration order,
//! rather than as an object that names each of them.
//!
//! A field is found by its position alone, among those that the struct stores:
//!
//! - `skip` and `skip_store` leave a field out, whose position the next one takes, and `skip_store_if` may leave out
//!   the last one;
//! - a value stored before a field was added at the end lacks it, and loads it by its `default`, or as `None`;
//! - a value with more elements than the struct has fields fails to load, as does an object;
//! - the getters, and the columns of an index, name a field by its identifier, and reach it at its position.
//!
//! The derive refuses what a list has no place for: an attribute that names a field (`tests/ui/unused/positional.rs`),
//! a predicate that would shift the fields after its own (`tests/ui/positional`),
//! and the struct in a flattened field (`tests/ui/flatten/positional.rs`).
//! What a read answers of a vnode of another kind is told in `unexpected_vnodes.rs`,
//! and what a `store` does over a vnode already there, in `overwritten_vnodes.rs`.

#![cfg(feature = "derive")]

use std::{assert_matches, cell::Cell, collections::BTreeMap, fmt::Debug, marker::PhantomData, slice};

use arbordb::{
    data::{encodes_as_stored, AIdentifiable, OptMut, Scalar, Seq},
    index::{AIndexed, IndexColumn, IndexDef},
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
    Value::Leaf(Scalar::Str(value.to_string()))
}

/// A list of the given elements.
fn list<const N: usize>(elements: [Value; N]) -> Value {
    Value::List(Vec::from(elements))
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

/// Asserts that `value` loads as `typed`.
#[track_caller]
fn assert_loads<T: AData + Debug + PartialEq>(w: &WriteTxn, value: &Value, typed: &T) {
    w.store_value("v", value).unwrap();

    assert_eq!(w.load::<T>("v").unwrap().as_ref(), Some(typed));
}

/// Asserts that `value` fails to load as a `T`, by the error that `refusal` tells.
#[track_caller]
fn assert_refused<T: AData + Debug>(w: &WriteTxn, value: &Value, refusal: &str) {
    w.store_value("v", value).unwrap();

    assert_eq!(w.load::<T>("v").unwrap_err().to_string(), refusal);
}

/// Asserts that `typed` is stored as `value`, and loads back from it,
/// whether its bytes, the same ones, are written straight, or through a writer, as an accessor does.
#[track_caller]
fn assert_stored<T: AData + Debug + PartialEq>(w: &WriteTxn, typed: &T, value: &Value) {
    assert!(encodes_as_stored(typed).unwrap(), "{typed:?}");

    w.store("v", typed).unwrap();
    assert_eq!(w.load_value("v").unwrap().as_ref(), Some(value));

    w.store("v", &None::<T>).unwrap();
    {
        let option: OptMut<'_, T> = w.fetch_mut("v").unwrap().unwrap();
        option.set(Some(typed)).unwrap();
    }
    assert_eq!(w.load_value("v").unwrap().as_ref(), Some(value), "through an accessor");

    assert_loads(w, value, typed);
}

#[test]
fn a_predicate_that_would_shift_a_field_fails_to_compile() {
    trybuild::TestCases::new().compile_fail("tests/ui/positional/*.rs");
}

/// The issue's type: a sample of a time series, thousands of which stand in a list (#10).
#[derive(AData, Clone, Debug, PartialEq)]
#[arbor(positional)]
struct Sample {
    ts:     i64,
    open:   f64,
    high:   f64,
    low:    f64,
    close:  f64,
    volume: f64,
    trades: u32,
    flag:   bool,
}

/// The sample taken at `ts`.
fn sample(ts: i64) -> Sample {
    Sample {
        ts,
        open: 1.5,
        high: 2.5,
        low: 0.5,
        close: 2.0,
        volume: 1_000.0,
        trades: 12,
        flag: true,
    }
}

/// What the sample taken at `ts` is stored as.
fn stored_sample(ts: i64) -> Value {
    let float = |value| Value::Leaf(Scalar::F64(value));

    list([
        int(ts),
        float(1.5),
        float(2.5),
        float(0.5),
        float(2.0),
        float(1_000.0),
        Value::Leaf(Scalar::U32(12)),
        Value::Leaf(Scalar::Bool(true)),
    ])
}

/// A struct with no field.
#[derive(AData, Debug, PartialEq)]
#[arbor(positional)]
struct Nothing {}

#[test]
fn a_positional_struct_is_stored_as_the_list_of_its_fields_in_declaration_order() {
    let table = table();
    let w = table.write().unwrap();

    assert_stored(&w, &sample(1), &stored_sample(1));
    assert_stored(
        &w,
        &vec![sample(1), sample(2)],
        &list([stored_sample(1), stored_sample(2)]),
    );
    assert_stored(&w, &Nothing {}, &list([]));
    assert_stored(&w, &[Nothing {}, Nothing {}], &list([list([]), list([])]));
}

/// A type that is not `AData`, which a field never stored may hold all the same.
#[derive(Debug, Default, PartialEq)]
struct Scratch(Vec<u8>);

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

/// The value seven, the default of a field that names a function.
fn seven() -> i64 {
    7
}

/// Whether `n` is zero: the predicate of a `skip_store_if`.
fn is_zero(n: &i64) -> bool {
    *n == 0
}

/// A struct whose fields take each attribute that a field may take in a list.
#[derive(AData, Debug, PartialEq)]
#[arbor(positional)]
struct Reading {
    id:       i64,
    #[arbor(skip)]
    cache:    Scratch,
    #[arbor(with = "twice")]
    doubled:  i64,
    #[arbor(skip_store, default = "seven")]
    computed: i64,
    #[arbor(store_with = "twice::store", load_with = "twice::load")]
    each:     i64,
    #[arbor(skip_load)]
    audit:    i64,
    #[arbor(default = "seven")]
    level:    i64,
    #[arbor(skip_store_if = "is_zero", default)]
    tail:     i64,
    #[arbor(skip)]
    after:    i64,
}

/// A reading of the given level and tail, as its fields that are never loaded hold their defaults, or not.
fn reading(level: i64, tail: i64, loaded: bool) -> Reading {
    let of = |value, default| if loaded { default } else { value };

    Reading {
        id: 1,
        cache: Scratch(if loaded { Vec::new() } else { vec![9] }),
        doubled: 2,
        computed: of(3, 7),
        each: 4,
        audit: of(5, 0),
        level,
        tail,
        after: of(6, 0),
    }
}

#[test]
fn a_field_takes_its_position_among_those_that_the_struct_stores_as_its_attributes_direct() {
    let table = table();
    let w = table.write().unwrap();

    // A field left out takes no position; a field never loaded keeps its own, whatever stands there.
    let whole = list([int(1), int(4), int(8), int(5), int(20), int(30)]);
    w.store("v", &reading(20, 30, false)).unwrap();

    assert_eq!(w.load_value("v").unwrap(), Some(whole.clone()));
    assert_loads(&w, &whole, &reading(20, 30, true));

    // The predicate leaves the last one out, and its default fills it in, as those of the fields that a list lacks.
    w.store("v", &reading(20, 0, false)).unwrap();

    assert_eq!(
        w.load_value("v").unwrap(),
        Some(list([int(1), int(4), int(8), int(5), int(20)]))
    );
    assert_eq!(w.load("v").unwrap(), Some(reading(20, 0, true)));
    assert_loads(&w, &list([int(1), int(4), int(8), int(5)]), &reading(7, 0, true));
    assert_loads(&w, &list([int(1), int(4), int(8)]), &reading(7, 0, true));
    assert_refused::<Reading>(&w, &list([int(1), int(4)]), "path not found: [2]");
}

thread_local! {
    /// How many times a predicate was asked, on this thread.
    static ASKED: Cell<usize> = const { Cell::new(0) };
}

/// Whether there is no note, which it counts that it was asked.
fn has_no_note(note: &Option<String>) -> bool {
    ASKED.set(ASKED.get() + 1);

    note.is_none()
}

/// An entry whose note is stored only where there is one.
#[derive(AData, Debug, PartialEq)]
#[arbor(positional)]
struct Entry {
    id:   i64,
    #[arbor(skip_store_if = "has_no_note")]
    note: Option<String>,
}

#[test]
fn a_predicate_is_asked_once_for_each_store_and_leaves_the_last_field_out_alone() {
    let table = table();
    let w = table.write().unwrap();

    let noted = Entry {
        id:   1,
        note: Some(String::from("first")),
    };
    let bare = Entry {
        id:   2,
        note: None,
    };

    // Each is stored five times: in memory, straight in each layout of a value, then through a writer;
    // and in the file, straight, then through a writer.
    assert_stored(&w, &noted, &list([int(1), text("first")]));
    assert_stored(&w, &bare, &list([int(2)]));
    assert_eq!(ASKED.get(), 10);
}

/// A point, as the first version of an application stores it.
#[derive(AData, Clone, Debug, PartialEq)]
#[arbor(positional)]
struct Point {
    x: i64,
    y: i64,
}

/// The same, once a later version added fields to it, at its end.
#[derive(AData, Clone, Debug, PartialEq)]
#[arbor(positional)]
struct LaterPoint {
    x:      i64,
    y:      i64,
    label:  Option<String>,
    #[arbor(default = "seven")]
    size:   i64,
    parent: Origin,
}

/// Where a point comes from, which may be missing, since its only field may.
#[derive(AData, Clone, Debug, PartialEq)]
#[arbor(positional)]
struct Origin {
    of: Option<i64>,
}

/// A point, as an application stored it before it turned positional.
#[derive(AData, Clone, Debug, PartialEq)]
struct NamedPoint {
    x: i64,
    y: i64,
}

/// The point at (1, 2).
const POINT: Point = Point {
    x: 1,
    y: 2,
};

#[test]
fn a_later_version_adds_its_fields_at_the_end_of_the_struct() {
    let table = table();
    let w = table.write().unwrap();

    let later = |label: Option<&str>, size, of| LaterPoint {
        x: 1,
        y: 2,
        label: label.map(String::from),
        size,
        parent: Origin {
            of,
        },
    };

    // Each field that the value lacks takes its own default, whichever version it was stored by.
    w.store("v", &POINT).unwrap();
    assert_eq!(w.load("v").unwrap(), Some(later(None, 7, None)));
    assert_loads(&w, &list([int(1), int(2), text("a")]), &later(Some("a"), 7, None));
    assert_loads(
        &w,
        &list([int(1), int(2), text("a"), int(3)]),
        &later(Some("a"), 3, None),
    );
    assert_stored(
        &w,
        &later(None, 3, Some(4)),
        &list([int(1), int(2), Value::Leaf(Scalar::Null), int(3), list([int(4)])]),
    );

    // The earlier version knows nothing of the fields added since: it takes none of them for what it is not.
    assert_refused::<Point>(
        &w,
        &list([int(1), int(2), text("a")]),
        "unexpected vnode at '[2]': expected the end of the list, found leaf",
    );

    // Nor does either layout take the values of the other.
    let named = NamedPoint {
        x: 1,
        y: 2,
    };

    w.store("named", &named).unwrap();
    w.store("listed", &POINT).unwrap();
    assert_eq!(
        w.load::<Point>("named").unwrap_err().to_string(),
        "unexpected vnode at '': expected list, found object"
    );
    assert_eq!(
        w.load::<NamedPoint>("listed").unwrap_err().to_string(),
        "unexpected vnode at '': expected object, found list"
    );
}

/// A type stored as a point.
#[derive(AData, Clone, Debug, PartialEq)]
#[arbor(from = "Point", into = "Point")]
struct Corner(i64, i64);

impl From<Point> for Corner {
    fn from(point: Point) -> Self {
        Self(point.x, point.y)
    }
}

impl From<Corner> for Point {
    fn from(corner: Corner) -> Self {
        Self {
            x: corner.0,
            y: corner.1,
        }
    }
}

/// An object that holds a point, and flattens a struct that holds another.
#[derive(AData, Clone, Debug, PartialEq)]
struct Segment {
    from:  Point,
    #[arbor(flatten)]
    other: End,
}

/// The other end of a segment.
#[derive(AData, Clone, Debug, PartialEq)]
struct End {
    to: Point,
}

/// A figure, whose tag names it.
#[derive(AData, Clone, Debug, PartialEq)]
enum Figure {
    Dot(Point),
    Line { from: Point, to: Point },
    Triangle(Point, Point, Point),
}

/// A place, which its shape tells: a point on a plane, or in space, or a name.
#[derive(AData, Clone, Debug, PartialEq)]
#[arbor(untagged)]
enum Place {
    Plane(Point),
    Space(SpacePoint),
    Named(String),
}

/// A point in space, whose list is longer than that of a [`Point`].
#[derive(AData, Clone, Debug, PartialEq)]
#[arbor(positional)]
struct SpacePoint {
    x: i64,
    y: i64,
    z: i64,
}

#[test]
fn a_positional_struct_stands_wherever_a_value_does() {
    let table = table();
    let w = table.write().unwrap();
    let point = || list([int(1), int(2)]);

    assert_stored(&w, &Some(POINT), &point());
    assert_stored(&w, &None::<Point>, &Value::Leaf(Scalar::Null));
    assert_stored(
        &w,
        &BTreeMap::from([(String::from("a"), POINT)]),
        &object([("a", point())]),
    );
    assert_stored(&w, &(POINT, [POINT; 0]), &list([point(), list([])]));
    assert_stored(&w, &Corner(1, 2), &point());
    assert_stored(
        &w,
        &Segment {
            from:  POINT,
            other: End {
                to: POINT,
            },
        },
        &object([("from", point()), ("to", point())]),
    );

    assert_stored(&w, &Figure::Dot(POINT), &object([("Dot", point())]));
    assert_stored(
        &w,
        &Figure::Line {
            from: POINT,
            to:   POINT,
        },
        &object([("Line", object([("from", point()), ("to", point())]))]),
    );
    assert_stored(
        &w,
        &Figure::Triangle(POINT, POINT, POINT),
        &object([("Triangle", list([point(), point(), point()]))]),
    );

    // An untagged enum tells two of them by their lengths, though the first would find each of its fields in the
    // second.
    let space = SpacePoint {
        x: 1,
        y: 2,
        z: 3,
    };

    assert_stored(&w, &Place::Plane(POINT), &point());
    assert_stored(&w, &Place::Space(space), &list([int(1), int(2), int(3)]));
    assert_stored(&w, &Place::Named(String::from("here")), &text("here"));
}

#[test]
fn the_getters_name_the_fields_and_reach_each_at_its_position() {
    let table = table();
    let w = table.write().unwrap();

    w.store("samples", &vec![sample(1), sample(2)]).unwrap();
    w.store("reading", &reading(20, 30, false)).unwrap();
    {
        let reading = w.fetch_mut::<ArborReadingMut>("reading").unwrap().unwrap();

        // A field that `skip` leaves out has no getter, and no position.
        assert_eq!(reading.each_mut().path().to_string(), "[2]");
        reading.level_mut().set(&21).unwrap();
        reading.tail_mut().set(&31).unwrap();
    }
    w.commit().unwrap();

    let r = table.read().unwrap();
    assert_eq!(r.load("reading").unwrap(), Some(reading(21, 31, true)));

    let samples: Seq<'_, Sample> = r.fetch("samples").unwrap().unwrap();
    let second = samples.get(1).unwrap().unwrap();

    assert_eq!(second.path().to_string(), "[1]");
    assert_eq!(second.trades().path().to_string(), "[1][6]");
    assert_eq!(second.ts().get().unwrap(), 2);
    assert_eq!(second.trades().get().unwrap(), 12);
    assert!(second.flag().get().unwrap());

    // The descriptor tells the names that no value holds, each at the position of its field.
    assert_eq!(ArborReadingDesc::TYPE_NAME, "Reading");
    assert_eq!(
        ArborReadingDesc::FIELDS,
        ["id", "doubled", "each", "audit", "level", "tail"]
    );
}

/// A struct that holds a field of each kind that an accessor changes in a way of its own, before another one.
#[derive(AData, Clone, Debug, PartialEq)]
#[arbor(positional)]
struct Slots {
    label: Option<String>,
    point: Option<Point>,
    tags:  BTreeMap<String, i64>,
    marks: Vec<i64>,
    last:  i64,
}

#[test]
fn a_field_changed_through_its_getter_leaves_the_others_in_their_places() {
    let table = table();
    let w = table.write().unwrap();
    let tag = |name: &str, value| (name.to_string(), value);

    let mut slots = Slots {
        label: Some(String::from("a")),
        point: None,
        tags:  BTreeMap::from([tag("x", 1)]),
        marks: vec![1],
        last:  9,
    };
    w.store("v", &slots).unwrap();
    {
        let at = w.fetch_mut::<ArborSlotsMut>("v").unwrap().unwrap();

        at.label_mut().clear().unwrap();
        at.point_mut().set(Some(&POINT)).unwrap();
        at.tags_mut().insert("y", &2).unwrap();
        assert!(at.tags_mut().remove("x").unwrap());
        at.marks_mut().push(&2).unwrap();
    }

    slots.label = None;
    slots.point = Some(POINT);
    slots.tags = BTreeMap::from([tag("y", 2)]);
    slots.marks = vec![1, 2];
    assert_eq!(w.load("v").unwrap(), Some(slots));
}

#[test]
fn an_accessor_adds_the_fields_that_an_earlier_value_lacks_in_their_order_alone() {
    let table = table();
    let w = table.write().unwrap();
    w.store("v", &POINT).unwrap();
    {
        let point = w.fetch_mut::<ArborLaterPointMut>("v").unwrap().unwrap();

        // The list ends before `label`, which `size` follows: nothing would stand between the two.
        assert_matches!(point.size_mut().set(&3), Err(AdbError::IndexOutOfRange { .. }));
        assert_eq!(w.load("v").unwrap(), Some(POINT));

        point.label_mut().clear().unwrap();
        point.size_mut().set(&3).unwrap();
    }

    assert_eq!(
        w.load_value("v").unwrap(),
        Some(list([int(1), int(2), Value::Leaf(Scalar::Null), int(3)]))
    );
}

/// A struct whose lifetime, type and constant are parameters, one of whose fields a raw identifier names.
#[derive(AData, Debug, PartialEq)]
#[arbor(positional)]
struct Stamped<'a, T, const N: usize> {
    r#type: i64,
    values: [T; N],
    #[arbor(skip)]
    of:     PhantomData<&'a str>,
}

/// A struct that no reference to its last field may point into.
#[derive(AData, Clone, Copy, Debug, PartialEq)]
#[arbor(positional)]
#[repr(C, packed)]
struct Packed {
    kind: u8,
    #[arbor(skip_store_if = "is_zero", default)]
    size: i64,
}

/// A node of a tree, which holds others.
#[derive(AData, Clone, Debug, PartialEq)]
#[arbor(positional)]
struct Node {
    id:       i64,
    children: Vec<Self>,
}

#[test]
fn a_definition_of_any_form_may_be_positional() {
    let table = table();
    let w = table.write().unwrap();

    let stamped = Stamped {
        r#type: 1,
        values: [POINT, POINT],
        of:     PhantomData,
    };
    let point = || list([int(1), int(2)]);

    assert_stored(&w, &stamped, &list([int(1), list([point(), point()])]));
    assert_eq!(ArborStampedDesc::FIELDS, ["type", "values"]);

    let kind = Value::Leaf(Scalar::U8(1));

    for (size, stored) in [(2, list([kind.clone(), int(2)])), (0, list([kind]))] {
        let packed = Packed {
            kind: 1,
            size,
        };

        assert_stored(&w, &packed, &stored);
    }

    let node = |id, children| Node {
        id,
        children,
    };

    assert_stored(
        &w,
        &node(1, vec![node(2, vec![]), node(3, vec![node(4, vec![])])]),
        &list([
            int(1),
            list([
                list([int(2), list([])]),
                list([int(3), list([list([int(4), list([])])])]),
            ]),
        ]),
    );
}

/// A city, whose name was stored at `town` before.
#[derive(AData, Clone, Debug, PartialEq)]
struct City {
    #[arbor(alias = "town")]
    name: String,
}

/// A trade, with indexes on fields of its own, one of which a raw identifier names,
/// on those of an object, and on those of another positional struct.
#[derive(AData, Clone, Debug, PartialEq)]
#[arbor(positional)]
#[arbor(index(name = "by_id", columns(id), unique))]
#[arbor(index(name = "by_symbol", columns(symbol, last.ts desc)))]
#[arbor(index(name = "by_city", columns(city.name)))]
#[arbor(index(name = "by_type", columns(r#type)))]
struct Trade {
    #[arbor(skip)]
    cache:  i64,
    symbol: String,
    id:     i64,
    city:   City,
    last:   Option<Sample>,
    #[arbor(default)]
    r#type: String,
}

/// The trade `id` of `symbol`, whose last sample was taken at `ts`, if any was.
fn trade(id: i64, symbol: &str, ts: Option<i64>) -> Trade {
    Trade {
        cache: 0,
        symbol: symbol.to_string(),
        id,
        city: City {
            name: format!("city of {id}"),
        },
        last: ts.map(sample),
        r#type: format!("type of {id}"),
    }
}

/// A text, as an index holds it.
fn key(value: &str) -> Scalar {
    Scalar::Str(value.to_string())
}

/// The paths that the column at `position` of the index `name` reads in turn, as texts.
fn paths(table: &Table, name: &str, position: usize) -> Vec<String> {
    let def = table.index_def(name).unwrap().expect("the index is registered");
    let column = &def.columns()[position];

    [column.path()]
        .into_iter()
        .chain(column.aliases())
        .map(VPath::to_string)
        .collect()
}

#[test]
fn a_column_names_a_field_and_reads_it_at_its_position() {
    let table = table();
    let w = table.write().unwrap();
    w.store("trades/1", &trade(1, "ABC", Some(10))).unwrap();
    w.commit().unwrap();

    // The type declares what an `IndexDef` built by hand would, over the position of the field.
    let column = IndexColumn::asc(VPath::root().child_index(1));
    let by_hand = IndexDef::new(String::from("by_id"), String::from("trades/*"), vec![column], true);
    assert_eq!(Trade::index_defs("trades/*")[0], by_hand);

    table.create_indexes::<Trade>("trades/*").unwrap();
    assert_eq!(table.index_def("by_id").unwrap(), Some(by_hand));
    table.ensure_indexes::<Trade>("trades/*").unwrap();

    assert_eq!(paths(&table, "by_symbol", 0), ["[0]"]);
    assert_eq!(paths(&table, "by_symbol", 1), ["[3][0]"]);
    assert_eq!(paths(&table, "by_city", 0), ["[2]/name", "[2]/town"]);

    // A trade stored before the indexes is found, as one stored after them is.
    let w = table.write().unwrap();
    w.store("trades/2", &trade(2, "ABC", Some(20))).unwrap();
    w.store("trades/3", &trade(3, "ABC", None)).unwrap();

    for (index, values, found) in [
        ("by_id", &[Scalar::I64(1)][..], trade(1, "ABC", Some(10))),
        ("by_id", &[Scalar::I64(3)], trade(3, "ABC", None)),
        ("by_city", &[key("city of 2")], trade(2, "ABC", Some(20))),
        ("by_type", &[key("type of 2")], trade(2, "ABC", Some(20))),
        ("by_symbol", &[key("ABC"), Scalar::I64(10)], trade(1, "ABC", Some(10))),
        ("by_symbol", &[key("ABC"), Scalar::Null], trade(3, "ABC", None)),
    ] {
        assert_eq!(
            w.find::<Trade>(index, values).unwrap(),
            slice::from_ref(&found),
            "{index}, under {values:?}"
        );
    }

    // A write to a field, through its getter, moves the value in the index, or is refused by a unique one.
    {
        let second = w.fetch_mut::<ArborTradeMut>("trades/2").unwrap().unwrap();
        second.id_mut().set(&4).unwrap();
        assert_matches!(second.id_mut().set(&1), Err(AdbError::UniqueViolation { .. }));
    }
    assert!(w.find::<Trade>("by_id", &[Scalar::I64(2)]).unwrap().is_empty());
    assert_eq!(w.find::<Trade>("by_id", &[Scalar::I64(4)]).unwrap()[0].id, 4);
    w.commit().unwrap();

    assert!(table.check_indexes().unwrap().iter().all(|report| report.is_sound()));
}

#[test]
fn a_value_that_lacks_a_field_is_indexed_under_null_though_the_field_loads_by_default() {
    let table = table();
    table.create_indexes::<Trade>("*").unwrap();

    // The trade was stored before it had a type.
    let Value::List(mut fields) = ({
        let w = table.write().unwrap();
        w.store("whole", &trade(1, "ABC", None)).unwrap();

        w.load_value("whole").unwrap().unwrap()
    }) else {
        panic!("a trade is a list");
    };
    fields.pop();

    let w = table.write().unwrap();
    w.store_value("earlier", &Value::List(fields)).unwrap();

    let found = w.find::<Trade>("by_type", &[Scalar::Null]).unwrap();
    assert_eq!(
        found,
        [Trade {
            r#type: String::new(),
            ..trade(1, "ABC", None)
        }]
    );
}

/// An object whose index goes through a positional struct, which was stored at `previous` before.
#[derive(AData, Clone, Debug, PartialEq)]
#[arbor(index(name = "by_ts", columns(last.ts)))]
struct Quote {
    #[arbor(alias = "previous")]
    last: Sample,
}

#[test]
fn a_column_of_an_object_goes_through_a_positional_struct() {
    let table = table();
    table.create_indexes::<Quote>("*").unwrap();

    // A sample that lacks its first field ends the search, as it does for a load: the alias is not looked at.
    assert_eq!(paths(&table, "by_ts", 0), ["last[0]", "last", "previous[0]"]);

    let w = table.write().unwrap();
    let quote = |ts| Quote {
        last: sample(ts),
    };

    w.store("1", &quote(5)).unwrap();
    w.store_value("2", &object([("previous", stored_sample(6))])).unwrap();

    for ts in [5, 6] {
        assert_eq!(w.find::<Quote>("by_ts", &[Scalar::I64(ts)]).unwrap(), [quote(ts)]);
    }
}
