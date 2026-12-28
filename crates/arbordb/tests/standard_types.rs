//! The collections of the standard library as `AData`: what each of them is stored as, and what it loads from.
//!
//! Each is stored as the list of its elements, and leaves no trace of itself:
//! a `VecDeque`, a `LinkedList`, a `BinaryHeap`, as a `Vec` is, and a set (`sets.rs`).
//! So a field may change from one of these types to another, and load the values that were stored before.

use arbordb::{
    data::{encodes_as_stored, Scalar, Seq, SeqMut},
    txn::WriteTxn,
    AData,
    ArborDb,
    Table,
    Value,
};

use std::{
    collections::{BTreeMap, BinaryHeap, LinkedList, VecDeque},
    fmt::Debug,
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

/// The list of the given integers.
fn integers<const N: usize>(elements: [i64; N]) -> Value {
    Value::List(elements.map(int).into())
}

/// Asserts that `typed` is stored as `value`, by its `store` and by the bytes that it writes straight away.
#[track_caller]
fn assert_stored<T: AData>(w: &WriteTxn, typed: &T, value: &Value) {
    w.store("v", typed).unwrap();

    assert_eq!(w.load_value("v").unwrap().as_ref(), Some(value));
    assert!(encodes_as_stored(typed).unwrap());
}

/// Asserts that `typed` is stored as `value`, and loads back from it.
#[track_caller]
fn assert_round_trips<T: AData + Debug + PartialEq>(w: &WriteTxn, typed: T, value: &Value) {
    assert_stored(w, &typed, value);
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
fn a_collection_is_stored_as_the_list_of_its_elements() {
    let table = table();
    let w = table.write().unwrap();

    // One that keeps an order is stored in it, whichever end its elements came in by.
    let mut queue = VecDeque::from([1_i64, 4]);
    queue.push_front(3);
    assert_round_trips(&w, queue, &integers([3, 1, 4]));
    assert_round_trips(&w, LinkedList::from([3_i64, 1, 4]), &integers([3, 1, 4]));
    assert_round_trips(&w, VecDeque::<i64>::new(), &integers([]));
    assert_round_trips(&w, LinkedList::<i64>::new(), &integers([]));

    // Its elements may be of any type, a collection included.
    assert_round_trips(
        &w,
        VecDeque::from([LinkedList::from([1_i64]), LinkedList::from([2, 3])]),
        &Value::List(vec![integers([1]), integers([2, 3])]),
    );
}

#[test]
fn a_heap_is_stored_from_its_greatest_element_to_its_least_and_loads_from_any_order() {
    let table = table();
    let w = table.write().unwrap();

    // Two heaps that hold the same are stored alike, whichever element was pushed first.
    for pushed in [[1_i64, 3, 2, 3], [3, 3, 2, 1], [2, 1, 3, 3]] {
        assert_stored(&w, &BinaryHeap::from(pushed), &integers([3, 3, 2, 1]));
    }

    for elements in [integers([3, 3, 2, 1]), integers([1, 3, 2, 3])] {
        w.store_value("v", &elements).unwrap();

        let heap = w.load::<BinaryHeap<i64>>("v").unwrap().unwrap();
        assert_eq!(heap.into_sorted_vec(), [1, 2, 3, 3]);
    }

    // Its accessor is that of a list, which puts a new element at the end: the next store of the heap orders them.
    {
        let elements: SeqMut<'_, i64> = w.fetch_mut::<SeqMut<'_, i64>>("v").unwrap().unwrap();
        elements.push(&9).unwrap();
    }

    let heap = w.load::<BinaryHeap<i64>>("v").unwrap().unwrap();
    assert_eq!(heap.peek(), Some(&9));
    assert_stored(&w, &heap, &integers([9, 3, 3, 2, 1]));
}

#[test]
fn a_collection_loads_from_the_list_that_another_one_stored() {
    let table = table();
    let w = table.write().unwrap();
    let list = integers([3, 1, 3]);

    assert_loads(&w, &list, vec![3_i64, 1, 3]);
    assert_loads(&w, &list, VecDeque::from([3_i64, 1, 3]));
    assert_loads(&w, &list, LinkedList::from([3_i64, 1, 3]));

    // None of them loads from an object, nor from a list of elements of another type.
    let object = Value::Node(BTreeMap::from([(String::from("a"), int(1))]));
    let refusals = [refusal::<VecDeque<i64>>, refusal::<LinkedList<i64>>];
    for refusal in refusals {
        assert_eq!(
            refusal(&w, &object),
            "unexpected vnode at '': expected list, found object"
        );
        assert_eq!(
            refusal(&w, &Value::List(vec![int(1), text("two")])),
            "type mismatch: expected i64, found str"
        );
    }
}

#[test]
fn the_accessors_of_a_collection_stored_as_a_list_are_those_of_a_vec() {
    let table = table();

    {
        let w = table.write().unwrap();
        w.store("queue", &VecDeque::from([1_i64, 2])).unwrap();

        {
            let queue: <VecDeque<i64> as AData>::Mut<'_> = w.fetch_mut("queue").unwrap().unwrap();
            queue.push(&3).unwrap();
            queue.get(0).unwrap().unwrap().set(&10).unwrap();
        }

        w.commit().unwrap();
    }

    let r = table.read().unwrap();
    let queue: Seq<'static, i64> = r.fetch::<<VecDeque<i64> as AData>::Ref<'_>>("queue").unwrap().unwrap();
    assert_eq!(queue.len().unwrap(), 3);
    assert_eq!(queue.get(0).unwrap().unwrap().get().unwrap(), 10);
    assert_eq!(r.load("queue").unwrap(), Some(VecDeque::from([10_i64, 2, 3])));

    let list: <LinkedList<i64> as AData>::Ref<'_> = r.fetch("queue").unwrap().unwrap();
    assert_eq!(list.get(2).unwrap().unwrap().get().unwrap(), 3);
}
