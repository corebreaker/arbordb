//! A set as `AData`: the list of its elements, in their order, whatever the type of the set.
//!
//! - Two sets that hold the same elements are stored as the same bytes: a `HashSet`, which gives its elements in
//!   another order each time, as a `BTreeSet`.
//! - A set loads from any list of its elements, and holds once those that are equal. So its accessors look for an
//!   element through the whole list, which another type may have stored in its own order.
//! - An insertion puts an element at its place, and moves those after it whole; a removal has them take one place less.
//!   Each is one write of the transaction: a unique index judges the set that it comes to, and none of the lists that
//!   it goes through.
//!
//! What a set leaves of the list that it is stored over is told in `overwritten_vnodes.rs`,
//! and that a change of one that changes nothing writes nothing, in `timestamps.rs`.

use std::{
    assert_matches,
    collections::{BTreeMap, BTreeSet, HashSet},
    fmt::Debug,
    hash::{BuildHasherDefault, DefaultHasher},
    sync::Arc,
};

use arbordb::{
    access::{MemTree, Writer},
    data::{encodes_as_stored, AIdentifiable, AMut, Leaf, MapMut, Scalar, Set, SetMut},
    index::{IndexColumn, IndexDef, Nulls},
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

/// The list of the given integers.
fn integers(elements: &[i64]) -> Value {
    Value::List(elements.iter().copied().map(int).collect())
}

/// An object that holds the given fields.
fn object<const N: usize>(fields: [(&str, Value); N]) -> Value {
    Value::Node(BTreeMap::from(fields.map(|(name, value)| (String::from(name), value))))
}

/// Asserts that `set` is stored as `value`, by its `store` and by the bytes that it writes straight away,
/// and that it loads back.
#[track_caller]
fn assert_round_trips<S: AData + Debug + PartialEq>(w: &WriteTxn, set: S, value: &Value) {
    w.store("v", &set).unwrap();

    assert_eq!(w.load_value("v").unwrap().as_ref(), Some(value));
    assert!(encodes_as_stored(&set).unwrap());
    assert_eq!(w.load("v").unwrap(), Some(set));
}

#[test]
fn a_set_is_stored_as_the_list_of_its_elements_in_their_order() {
    let table = table();
    let w = table.write().unwrap();
    let expected = integers(&[-5, 0, 3, 12, 100]);

    // Whatever the order in which the elements came in, and the one in which a hasher gives them.
    assert_round_trips(&w, BTreeSet::from([100_i64, 3, -5, 12, 0]), &expected);
    assert_round_trips(&w, HashSet::from([12_i64, 0, 100, -5, 3]), &expected);

    let hashed: HashSet<i64, BuildHasherDefault<DefaultHasher>> = [3, 100, 0, 12, -5].into_iter().collect();
    assert_round_trips(&w, hashed, &expected);

    // The order is that of the elements, not that of their texts, nor of their encodings.
    assert_round_trips(
        &w,
        HashSet::from(["b", "a", "é", "", "ab"].map(String::from)),
        &Value::List(["", "a", "ab", "b", "é"].map(text).into()),
    );
    assert_round_trips(
        &w,
        BTreeSet::from([(2_i64, false), (1, true), (1, false)]),
        &Value::List(
            [(1, false), (1, true), (2, false)]
                .map(|(n, flag)| Value::List(vec![int(n), Value::Leaf(Scalar::Bool(flag))]))
                .into(),
        ),
    );
    assert_round_trips(
        &w,
        BTreeSet::from([BTreeSet::from([3_i64, 2]), BTreeSet::from([9]), BTreeSet::new()]),
        &Value::List(vec![integers(&[]), integers(&[2, 3]), integers(&[9])]),
    );

    assert_round_trips(&w, BTreeSet::<i64>::new(), &integers(&[]));
    assert_round_trips(&w, HashSet::<i64>::new(), &integers(&[]));
}

#[test]
fn a_set_loads_from_any_list_of_its_elements() {
    let table = table();
    let w = table.write().unwrap();

    // A field that was a `Vec` holds them in any order, and several times.
    w.store("v", &vec![3_i64, 1, 3, 2, 1]).unwrap();
    assert_eq!(w.load("v").unwrap(), Some(BTreeSet::from([1_i64, 2, 3])));
    assert_eq!(w.load("v").unwrap(), Some(HashSet::from([1_i64, 2, 3])));

    // It takes no other kind of vnode, nor an element of another type.
    for (value, refusal) in [
        (
            object([("a", int(1))]),
            "unexpected vnode at '': expected list, found object",
        ),
        (int(1), "unexpected vnode at '': expected list, found leaf"),
        (
            Value::List(vec![int(1), text("2")]),
            "type mismatch: expected i64, found str",
        ),
    ] {
        w.store_value("v", &value).unwrap();

        assert_eq!(w.load::<BTreeSet<i64>>("v").unwrap_err().to_string(), refusal);
        assert_eq!(w.load::<HashSet<i64>>("v").unwrap_err().to_string(), refusal);
    }
}

#[test]
fn an_accessor_looks_for_an_element_through_the_whole_list() {
    let table = table();
    {
        let w = table.write().unwrap();
        w.store("set", &HashSet::from([2_i64, 1, 3])).unwrap();
        w.store("list", &vec![3_i64, 1, 3, 2]).unwrap();
        w.store("empty", &BTreeSet::<i64>::new()).unwrap();
        w.store_value("mixed", &Value::List(vec![int(1), text("2")])).unwrap();
        w.commit().unwrap();
    }

    let r = table.read().unwrap();
    let set: Set<'_, i64> = r.fetch::<<HashSet<i64> as AData>::Ref<'_>>("set").unwrap().unwrap();
    assert_eq!(set.len().unwrap(), 3);
    assert!(!set.is_empty().unwrap());
    assert_eq!(set.path(), &VPath::root());

    let element: Leaf<'_, i64> = set.get(1).unwrap().unwrap();
    assert_eq!(element.get().unwrap(), 2);
    assert_eq!(element.path().to_string(), "[1]");
    assert!(set.get(3).unwrap().is_none());

    // One that another type stored has its elements in the order of that type, and as many as it holds.
    let list: Set<'_, i64> = r.fetch::<<BTreeSet<i64> as AData>::Ref<'_>>("list").unwrap().unwrap();
    assert_eq!(list.len().unwrap(), 4);
    assert_eq!(list.get(0).unwrap().unwrap().get().unwrap(), 3);

    for (value, held) in [(0, false), (1, true), (2, true), (3, true), (4, false)] {
        assert_eq!(set.contains(&value).unwrap(), held, "{value}");
        assert_eq!(list.contains(&value).unwrap(), held, "{value}");
    }

    let empty: Set<'_, i64> = r.fetch("empty").unwrap().unwrap();
    assert!(empty.is_empty().unwrap());
    assert!(!empty.contains(&1).unwrap());

    // It loads no element past the one that it finds, and fails on one of another type.
    let mixed: Set<'_, i64> = r.fetch("mixed").unwrap().unwrap();
    assert!(mixed.contains(&1).unwrap());
    assert_matches!(mixed.contains(&2), Err(AdbError::TypeMismatch { .. }));
}

/// Inserts each of `insertions` in turn in the set `v`, which holds `before`, through its mutable accessor:
/// the element, then what the insertion answers, and what the list holds then.
#[track_caller]
fn assert_inserts(w: &WriteTxn, before: &[i64], insertions: &[(i64, bool, &[i64])]) {
    w.store("v", &before.to_vec()).unwrap();
    let set: SetMut<'_, i64> = w.fetch_mut("v").unwrap().unwrap();

    for (value, inserted, after) in insertions {
        assert_eq!(set.insert(value).unwrap(), *inserted, "{value} in {before:?}");
        assert_eq!(
            w.load_value("v").unwrap(),
            Some(integers(after)),
            "{value} in {before:?}"
        );
        assert_eq!(set.len().unwrap(), after.len());
        assert!(set.contains(value).unwrap());
    }
}

#[test]
fn an_element_is_inserted_at_its_place() {
    let table = table();
    let w = table.write().unwrap();

    // At the end, at the beginning, in between, and one that the set holds already.
    assert_inserts(
        &w,
        &[],
        &[
            (20, true, &[20]),
            (30, true, &[20, 30]),
            (10, true, &[10, 20, 30]),
            (25, true, &[10, 20, 25, 30]),
            (10, false, &[10, 20, 25, 30]),
            (30, false, &[10, 20, 25, 30]),
            (0, true, &[0, 10, 20, 25, 30]),
        ],
    );

    // In a list that stands in another order, before the first element that is greater:
    // nothing moves but those after it, and what it holds several times stays so.
    assert_inserts(
        &w,
        &[20, 10, 30, 10],
        &[
            (15, true, &[15, 20, 10, 30, 10]),
            (30, false, &[15, 20, 10, 30, 10]),
            (25, true, &[15, 20, 10, 25, 30, 10]),
            (40, true, &[15, 20, 10, 25, 30, 10, 40]),
        ],
    );
}

#[test]
fn an_element_is_removed_wherever_it_stands() {
    let table = table();
    let w = table.write().unwrap();

    w.store("v", &HashSet::from([3_i64, 1, 2])).unwrap();
    {
        let set: SetMut<'_, i64> = w.fetch_mut("v").unwrap().unwrap();
        assert!(set.remove(&2).unwrap());
        assert!(!set.remove(&2).unwrap());
        assert!(!set.contains(&2).unwrap());
        assert!(!set.is_empty().unwrap());
        assert_eq!(set.path(), &VPath::root());
    }
    assert_eq!(w.load_value("v").unwrap(), Some(integers(&[1, 3])));

    // Another type may have stored several that are equal: the set holds none of them any more.
    w.store("v", &vec![3_i64, 1, 3, 2, 3, 3]).unwrap();
    {
        let set: SetMut<'_, i64> = w.fetch_mut("v").unwrap().unwrap();
        assert!(set.remove(&3).unwrap());
        assert_eq!(w.load_value("v").unwrap(), Some(integers(&[1, 2])));

        assert!(set.remove(&1).unwrap());
        assert!(set.remove(&2).unwrap());
        assert!(set.is_empty().unwrap());
    }
    assert_eq!(w.load("v").unwrap(), Some(HashSet::<i64>::new()));
}

#[test]
fn a_set_is_edited_where_it_stands_in_the_value_that_holds_it() {
    let table = table();
    let w = table.write().unwrap();
    let sets = |a: &[i64], b: &[i64]| object([("a", integers(a)), ("b", integers(b))]);

    w.store_value("v", &sets(&[1, 3], &[1, 3])).unwrap();
    {
        let map: MapMut<'_, BTreeSet<i64>> = w.fetch_mut("v").unwrap().unwrap();
        let set: SetMut<'_, i64> = map.get("b").unwrap().unwrap();
        assert_eq!(set.path().to_string(), "b");

        assert!(set.insert(&2).unwrap());
        assert_eq!(w.load_value("v").unwrap(), Some(sets(&[1, 3], &[1, 2, 3])));

        assert!(set.remove(&1).unwrap());
        assert_eq!(w.load_value("v").unwrap(), Some(sets(&[1, 3], &[2, 3])));
    }

    // However much the value holds beside it.
    let beside_a_text = |set: &[i64]| object([("set", integers(set)), ("text", text(&"x".repeat(100_000)))]);
    w.store_value("v", &beside_a_text(&[1, 3])).unwrap();

    let map: MapMut<'_, BTreeSet<i64>> = w.fetch_mut("v").unwrap().unwrap();
    let set: SetMut<'_, i64> = map.get("set").unwrap().unwrap();
    assert_eq!(
        [1, 2, 3, 4].map(|value| set.contains(&value).unwrap()),
        [true, false, true, false]
    );

    assert!(set.insert(&2).unwrap());
    assert!(!set.insert(&3).unwrap());
    assert!(set.remove(&1).unwrap());
    assert!(!set.remove(&4).unwrap());
    assert_eq!(w.load_value("v").unwrap(), Some(beside_a_text(&[2, 3])));
}

/// A unique index on the element at `index` of the list `xs` that each entity holds.
/// Its `Null`s are not distinct: one entity alone may hold a list too short to have that element.
fn by_element(index: u64) -> IndexDef {
    IndexDef::new(
        String::from("by_element"),
        String::from("*"),
        vec![IndexColumn::asc(VPath::root().child_name("xs").child_index(index))],
        true,
    )
    .with_nulls(Nulls::NotDistinct)
}

/// The set of the file `path`, whose value holds it at `xs`.
fn set_of<'t>(w: &'t WriteTxn, path: &str) -> SetMut<'t, i64> {
    let map: MapMut<'t, BTreeSet<i64>> = w.fetch_mut(path).unwrap().unwrap();

    map.get("xs").unwrap().unwrap()
}

#[test]
fn an_insertion_is_judged_by_a_unique_index_as_one_write() {
    let table = table();
    table.create_index(&by_element(0)).unwrap();

    let w = table.write().unwrap();
    let xs = |elements: &[i64]| object([("xs", integers(elements))]);
    w.store_value("a", &xs(&[5, 6])).unwrap();
    w.store_value("b", &xs(&[])).unwrap();
    w.store_value("c", &xs(&[7])).unwrap();

    // Before the first element, a place is made: were it seen empty, it would have the key of `b`, which holds none.
    assert!(set_of(&w, "a").insert(&1).unwrap());
    assert_eq!(w.load_value("a").unwrap(), Some(xs(&[1, 5, 6])));

    // One that the index refuses leaves the set as it was, and indexed.
    assert_matches!(set_of(&w, "c").insert(&1), Err(AdbError::UniqueViolation { .. }));
    assert_eq!(w.load_value("c").unwrap(), Some(xs(&[7])));

    // So does a removal that would leave the set with the first element of another one, or with none.
    assert_matches!(set_of(&w, "c").remove(&7), Err(AdbError::UniqueViolation { .. }));
    assert_eq!(w.load_value("c").unwrap(), Some(xs(&[7])));

    w.commit().unwrap();

    let r = table.read().unwrap();
    let found: Vec<BTreeMap<String, BTreeSet<i64>>> = r.find("by_element", &[]).unwrap();
    let firsts: Vec<_> = found.iter().map(|value| value["xs"].first().copied()).collect();
    assert_eq!(firsts, [None, Some(1), Some(7)]);
    assert!(table.check_index("by_element").unwrap().is_sound());
}

#[test]
fn a_removal_of_several_equal_elements_is_judged_by_a_unique_index_as_one_write() {
    let table = table();
    table.create_index(&by_element(2)).unwrap();

    let w = table.write().unwrap();
    let xs = |elements: &[i64]| object([("xs", integers(elements))]);
    w.store_value("a", &xs(&[1, 2, 1, 5])).unwrap();
    w.store_value("b", &xs(&[0, 3, 5])).unwrap();

    // Once one of the two is removed, the third element of `a` would be that of `b`.
    assert!(set_of(&w, "a").remove(&1).unwrap());
    assert_eq!(w.load_value("a").unwrap(), Some(xs(&[2, 5])));
    w.commit().unwrap();

    assert!(table.check_index("by_element").unwrap().is_sound());
}

// A tree serves one thread at a time, here behind the `Arc` that an accessor holds.
#[allow(clippy::arc_with_non_send_sync)]
#[test]
fn an_accessor_edits_the_set_of_a_tree_as_it_does_that_of_a_file() {
    let tree = Arc::new(MemTree::from(integers(&[10, 20, 30])));
    let set: SetMut<'_, i64> = AMut::open(Arc::clone(&tree) as Arc<dyn Writer>, VPath::root());

    assert!(set.insert(&15).unwrap());
    assert!(set.insert(&5).unwrap());
    assert!(set.insert(&40).unwrap());
    assert!(!set.insert(&40).unwrap());
    assert!(set.remove(&20).unwrap());
    assert_eq!(tree.to_value(), integers(&[5, 10, 15, 30, 40]));

    // A tree that a value is stored into takes one write at each vnode: an insertion moves none there.
    let new = Arc::new(MemTree::new());
    BTreeSet::from([10_i64, 20]).store(&*new, &VPath::root()).unwrap();
    let set: SetMut<'_, i64> = AMut::open(Arc::clone(&new) as Arc<dyn Writer>, VPath::root());

    assert!(set.insert(&30).unwrap());
    assert_eq!(new.to_value(), integers(&[10, 20, 30]));
    assert_matches!(set.insert(&15), Err(AdbError::NodeWrittenTwice(_)));
}

/// Sets of the types that the derive reads.
#[cfg(feature = "derive")]
mod derived {
    use super::*;

    /// A point, which knows two of the fields of the object that holds it.
    #[derive(AData, Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
    struct Point {
        x: i64,
        y: i64,
    }

    /// The point `(n, n)`.
    fn point(n: i64) -> Point {
        Point {
            x: n,
            y: n,
        }
    }

    /// What the point `(n, n)` is stored as.
    fn stored(n: i64) -> Value {
        object([("x", int(n)), ("y", int(n))])
    }

    /// The object of the point `(n, n)`, which holds beside it, in fields that a later version of the type added,
    /// what an element may hold: a leaf, a list, an object, whose keys are those that a path takes for steps,
    /// and empty containers.
    fn noted(n: i64) -> Value {
        object([
            ("x", int(n)),
            ("y", int(n)),
            ("note", text("later")),
            ("none", Value::Leaf(Scalar::Null)),
            (
                "list",
                Value::List(vec![int(1), integers(&[2, 3]), object([("a", int(4))])]),
            ),
            (
                "keys",
                object([("", int(1)), (".", int(2)), ("..", integers(&[3])), ("a/b[0]", int(4))]),
            ),
            ("empty list", integers(&[])),
            ("empty object", object([])),
        ])
    }

    #[test]
    fn a_set_holds_the_values_of_a_derived_type() {
        let table = table();
        let w = table.write().unwrap();
        let expected = Value::List(vec![stored(1), stored(2), stored(3)]);

        assert_round_trips(&w, BTreeSet::from([point(3), point(1), point(2)]), &expected);
        assert_round_trips(&w, HashSet::from([point(3), point(1), point(2)]), &expected);
    }

    /// Edits `set`, which holds the points 1, 3 and 5 as [`noted`] tells them, and whose list `held` answers.
    fn edit(set: &SetMut<'_, Point>, held: impl Fn() -> Value) {
        assert_eq!(held(), Value::List(vec![noted(1), noted(3), noted(5)]));

        // The new element takes nothing of the one whose place it takes.
        assert!(set.insert(&point(2)).unwrap());
        assert_eq!(held(), Value::List(vec![noted(1), stored(2), noted(3), noted(5)]));

        // One that the set holds already is left as it is.
        assert!(!set.insert(&point(3)).unwrap());
        assert!(set.insert(&point(0)).unwrap());
        assert!(set.insert(&point(6)).unwrap());
        assert!(set.remove(&point(1)).unwrap());
        assert_eq!(
            held(),
            Value::List(vec![stored(0), stored(2), noted(3), noted(5), stored(6)])
        );
    }

    // A tree serves one thread at a time, here behind the `Arc` that an accessor holds.
    #[allow(clippy::arc_with_non_send_sync)]
    #[test]
    fn an_insertion_moves_the_elements_after_it_with_all_that_they_hold() {
        let value = Value::List(vec![noted(1), noted(3), noted(5)]);

        // In a file, where they all move at once.
        let table = table();
        let w = table.write().unwrap();
        w.store_value("v", &value).unwrap();
        edit(&w.fetch_mut("v").unwrap().unwrap(), || {
            w.load_value("v").unwrap().unwrap()
        });

        // Through any other writer, which copies each vnode that they hold.
        let tree = Arc::new(MemTree::from(value));
        edit(&AMut::open(Arc::clone(&tree) as Arc<dyn Writer>, VPath::root()), || {
            tree.to_value()
        });
    }

    /// A struct that holds a set of each type.
    #[derive(AData, Debug, PartialEq)]
    struct Post {
        tags:  BTreeSet<String>,
        votes: HashSet<u32>,
    }

    #[test]
    fn the_accessors_of_a_struct_open_its_sets() {
        let table = table();
        let w = table.write().unwrap();
        let post = Post {
            tags:  BTreeSet::from(["rust", "db"].map(String::from)),
            votes: HashSet::from([7, 3]),
        };

        w.store("v", &post).unwrap();
        assert_eq!(w.load("v").unwrap(), Some(post));

        {
            let post: ArborPostMut<'_> = w.fetch_mut("v").unwrap().unwrap();
            assert!(post.tags_mut().insert(&String::from("index")).unwrap());
            assert!(post.votes_mut().remove(&3).unwrap());
        }

        let post: ArborPost<'_> = w.fetch("v").unwrap().unwrap();
        assert_eq!(post.tags().get(1).unwrap().unwrap().get().unwrap(), "index");
        assert!(post.votes().contains(&7).unwrap());
        assert_eq!(post.votes().len().unwrap(), 1);
    }
}
