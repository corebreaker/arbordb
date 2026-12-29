//! Tuples of one to twelve elements, and arrays, as `AData`.
//!
//! Each is stored as the list of its elements, as a `Vec` is. But its type tells how many it has, and what each is:
//!
//! - it loads from a list of that length alone, since nothing would tell of one element more, or of one less;
//! - its accessors open each element without a read, and none of them adds one;
//! - an element takes any type that is `AData`, a tuple or an array in turn.

use std::{collections::BTreeMap, fmt::Debug, ops::RangeInclusive};

use arbordb::{
    data::{AIdentifiable, Array, ArrayMut, Leaf, LeafMut, MapMut, OptMut, Scalar, Seq, SeqMut, Tuple, TupleMut},
    txn::WriteTxn,
    AData,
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

/// The list of the integers of `range`.
fn integers(range: RangeInclusive<i64>) -> Value {
    Value::List(range.map(int).collect())
}

/// A map with one entry.
fn entry<T>(name: &str, value: T) -> BTreeMap<String, T> {
    BTreeMap::from([(name.to_string(), value)])
}

/// Asserts that `typed` is stored as `value`, and loads back from it.
#[track_caller]
fn assert_stored<T: AData + Debug + PartialEq>(w: &WriteTxn, typed: T, value: Value) {
    w.store("v", &typed).unwrap();

    assert_eq!(w.load_value("v").unwrap(), Some(value));
    assert_eq!(w.load::<T>("v").unwrap(), Some(typed));
}

/// Asserts that `value` fails to load as a `T`, by the error that `refusal` tells.
#[track_caller]
fn assert_refused<T: AData + Debug>(w: &WriteTxn, value: &Value, refusal: &str) {
    w.store_value("v", value).unwrap();

    assert_eq!(w.load::<T>("v").unwrap_err().to_string(), refusal);
}

#[test]
fn a_tuple_or_an_array_is_stored_as_the_list_of_its_elements() {
    let table = table();
    let w = table.write().unwrap();

    // Each element of a tuple has a type of its own, a container included.
    assert_stored(
        &w,
        (5_i64, String::from("five"), true),
        list([int(5), text("five"), Value::Leaf(Scalar::Bool(true))]),
    );
    assert_stored(
        &w,
        (1_i64, vec![2_i64, 3], entry("four", 4_i64)),
        list([int(1), integers(2..=3), Value::Node(entry("four", int(4)))]),
    );

    // An array has any length, none included.
    assert_stored(&w, [1_i64, 2, 3], integers(1..=3));
    assert_stored(&w, [String::from("one")], list([text("one")]));
    assert_stored(&w, <[i64; 0]>::default(), list([]));
    assert_stored(&w, [7_i64; 1_000], Value::List(vec![int(7); 1_000]));

    // One holds another, or an option, whose `None` is a `Null` leaf that keeps its place.
    assert_stored(
        &w,
        ((1_i64, 2_i64), [3_i64, 4], [(5_i64, [6_i64])]),
        list([integers(1..=2), integers(3..=4), list([list([int(5), list([int(6)])])])]),
    );
    assert_stored(
        &w,
        (None::<i64>, Some(1_i64)),
        list([Value::Leaf(Scalar::Null), int(1)]),
    );
}

/// Asserts, of a tuple of the integers of each line, one to as many as it has elements,
/// that it is stored as their list, that it loads from no list of another length,
/// and that its accessors give one for each of them, which changes it, then reads it.
macro_rules! assert_tuples {
    ($table:expr; $($($n:literal)+;)+) => {$({
        type Integers = ($(assert_tuples!(@integer $n),)+);

        let len = [$($n),+].len() as i64;
        let w = $table.write().unwrap();

        assert_refused::<Integers>(
            &w,
            &integers(1..=len + 1),
            &format!("unexpected vnode at '[{len}]': expected the end of the list, found leaf"),
        );
        assert_refused::<Integers>(&w, &integers(1..=len - 1), &format!("path not found: [{}]", len - 1));
        assert_stored::<Integers>(&w, ($($n,)+), integers(1..=len));

        {
            let tuple: TupleMut<'_, Integers> = w.fetch_mut("v").unwrap().unwrap();

            for element in <[LeafMut<'_, i64>; _]>::from(tuple.elements()) {
                element.set(&(element.get().unwrap() * 2)).unwrap();
            }
        }
        w.commit().unwrap();

        let tuple: Tuple<'_, Integers> = $table.read().unwrap().fetch("v").unwrap().unwrap();
        let elements = <[Leaf<'_, i64>; _]>::from(tuple.elements());

        assert_eq!(elements.map(|element| element.get().unwrap()), [$($n * 2),+]);
    })+};
    (@integer $n:literal) => { i64 };
}

#[test]
fn a_tuple_has_one_to_twelve_elements() {
    let table = table();

    assert_tuples! {
        table;
        1;
        1 2;
        1 2 3;
        1 2 3 4;
        1 2 3 4 5;
        1 2 3 4 5 6;
        1 2 3 4 5 6 7;
        1 2 3 4 5 6 7 8;
        1 2 3 4 5 6 7 8 9;
        1 2 3 4 5 6 7 8 9 10;
        1 2 3 4 5 6 7 8 9 10 11;
        1 2 3 4 5 6 7 8 9 10 11 12;
    }
}

#[test]
fn a_list_of_another_length_is_refused_wherever_it_stands() {
    let table = table();
    let w = table.write().unwrap();

    // The error tells of the first element past those of the type, or of the first that the list lacks.
    assert_refused::<[i64; 2]>(
        &w,
        &integers(1..=4),
        "unexpected vnode at '[2]': expected the end of the list, found leaf",
    );
    assert_refused::<[i64; 0]>(
        &w,
        &list([list([])]),
        "unexpected vnode at '[0]': expected the end of the list, found list",
    );
    assert_refused::<[i64; 3]>(&w, &integers(1..=1), "path not found: [1]");

    // Each element is needed, an option included, though a field may go without one.
    assert_refused::<(i64, Option<i64>)>(&w, &integers(1..=1), "path not found: [1]");
    assert_refused::<[Option<i64>; 2]>(&w, &integers(1..=1), "path not found: [1]");

    // So it is wherever the list stands.
    assert_refused::<Vec<(i64, i64)>>(&w, &list([integers(1..=2), integers(1..=1)]), "path not found: [1][1]");
    assert_refused::<(i64, [i64; 2])>(
        &w,
        &list([int(1), integers(1..=3)]),
        "unexpected vnode at '[1][2]': expected the end of the list, found leaf",
    );

    // The length is told before what the elements are, each of which fails to load by its own error.
    assert_refused::<(String, i64)>(
        &w,
        &integers(1..=3),
        "unexpected vnode at '[2]': expected the end of the list, found leaf",
    );
    assert_refused::<(String, i64)>(&w, &integers(1..=2), "type mismatch: expected str, found i64");
    assert_refused::<[[i64; 1]; 2]>(
        &w,
        &list([integers(1..=1), int(2)]),
        "unexpected vnode at '[1]': expected list, found leaf",
    );
}

#[test]
fn a_tuple_or_an_array_stands_wherever_a_value_does() {
    let table = table();
    let w = table.write().unwrap();

    assert_stored(
        &w,
        vec![(1_i64, String::from("one")), (2, String::from("two"))],
        list([list([int(1), text("one")]), list([int(2), text("two")])]),
    );
    assert_stored(
        &w,
        entry("pair", [1_i64, 2]),
        Value::Node(entry("pair", integers(1..=2))),
    );
    assert_stored(&w, Some((1_i64, 2_i64)), integers(1..=2));
    assert_stored(&w, None::<[i64; 2]>, Value::Leaf(Scalar::Null));

    // An accessor puts one in place of a vnode, or after the last element of a list.
    w.store("options", &vec![Some((1_i64, 2_i64)), None, Some((5, 6))])
        .unwrap();
    w.store("map", &entry("a", [1_i64, 2])).unwrap();
    {
        let options: SeqMut<'_, Option<(i64, i64)>> = w.fetch_mut("options").unwrap().unwrap();
        let second: OptMut<'_, (i64, i64)> = options.get(1).unwrap().unwrap();
        second.set(Some(&(3, 4))).unwrap();
        options.push(&Some((7, 8))).unwrap();

        let map: MapMut<'_, [i64; 2]> = w.fetch_mut("map").unwrap().unwrap();
        map.insert("a", &[3, 4]).unwrap();
        map.insert("b", &[5, 6]).unwrap();
    }

    assert_eq!(
        w.load("options").unwrap(),
        Some(vec![(1_i64, 2_i64), (3, 4), (5, 6), (7, 8)])
    );
    assert_eq!(
        w.load("map").unwrap(),
        Some(BTreeMap::from([
            (String::from("a"), [3_i64, 4]),
            (String::from("b"), [5, 6]),
        ]))
    );
}

#[test]
fn an_accessor_opens_each_element_by_its_type_and_an_array_by_its_index_too() {
    let table = table();
    let w = table.write().unwrap();
    let rows = || {
        vec![
            (1_i64, [String::from("a"), String::from("b")]),
            (2, [String::from("c"), String::from("d")]),
        ]
    };

    w.store("rows", &rows()).unwrap();
    {
        let rows: SeqMut<'_, (i64, [String; 2])> = w.fetch_mut("rows").unwrap().unwrap();
        let row: TupleMut<'_, (i64, [String; 2])> = rows.get(1).unwrap().unwrap();
        let (number, letters): (LeafMut<'_, i64>, ArrayMut<'_, String, 2>) = row.elements();

        assert_eq!(row.path().to_string(), "[1]");
        assert_eq!(number.path().to_string(), "[1][0]");
        assert_eq!(letters.path().to_string(), "[1][1]");

        number.set(&20).unwrap();
        letters.get(1).unwrap().set(&String::from("D")).unwrap();
        assert!(letters.get(2).is_none());

        let [first, second] = letters.elements();
        assert_eq!([first.get().unwrap(), second.get().unwrap()], ["c", "D"]);
    }
    w.commit().unwrap();

    let rows: Seq<'_, (i64, [String; 2])> = table.read().unwrap().fetch("rows").unwrap().unwrap();
    let row: Tuple<'_, (i64, [String; 2])> = rows.get(1).unwrap().unwrap();
    let (number, letters): (Leaf<'_, i64>, Array<'_, String, 2>) = row.elements();

    assert_eq!(row.path().to_string(), "[1]");
    assert_eq!(letters.path().to_string(), "[1][1]");

    assert_eq!(number.get().unwrap(), 20);
    assert_eq!(letters.get(0).unwrap().get().unwrap(), "c");
    assert!(letters.get(2).is_none());

    let [first, second] = letters.elements();
    assert_eq!([first.get().unwrap(), second.get().unwrap()], ["c", "D"]);

    // The type tells how many elements there are: an accessor opens one that the value lacks, whose read then fails.
    let longer: Seq<'_, (i64, [String; 3])> = table.read().unwrap().fetch("rows").unwrap().unwrap();
    let (_, letters) = longer.get(1).unwrap().unwrap().elements();

    assert_eq!(
        letters.get(2).unwrap().get().unwrap_err().to_string(),
        "path not found: [1][1][2]"
    );
}
