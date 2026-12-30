//! A value that `AData::store` writes over a vnode already there takes its place whole,
//! but for a struct stored as an object, or a range, which writes its fields into the one there.
//!
//! `AData::store` takes any `Writer`: the cursor that `fetch_mut` hands an accessor of the caller's own,
//! or a writer of the caller's own. Over a vnode already there, a scalar, `None` and a derived enum replace it,
//! as do the enums of the standard library, a `Result` and a `Bound`,
//! and so do a list and a map: one that finds a container of its kind holding more than it stores —
//! elements past its length, fields it does not hold — clears it first, so that none of what it held survives.
//! The list is that of a `Vec`, or of another collection that keeps its elements in an order of their own,
//! or of a type that tells how many elements it has: a tuple, an array, or a positional struct,
//! which would not load from a longer one.
//! A set and a heap clear the list that they find whatever it holds, since the element at an index is another one
//! each time: it takes nothing from the one that stood there.
//! A `Value` takes the place of what stands there as the scalar, the list or the map that it holds does.
//! Any other derived struct writes its fields into the object there, and leaves the others,
//! as the fields of a flattened struct merge into the object of its parent. So does a range, of its bounds.
//! The in-memory writer that builds a value for `store` refuses to clear a container that an earlier write placed,
//! as it refuses any second write at a vnode: a list or a map stored over one that another field stored,
//! and that holds more, is refused. The derive refuses to compile two fields stored at one name,
//! so that the second can only be a field of a flattened type written by hand, which declares no names.

#![cfg(feature = "derive")]

use std::{
    collections::{BTreeMap, BTreeSet, BinaryHeap, HashMap, HashSet, LinkedList, VecDeque},
    ops::Bound,
    sync::{Arc, Mutex},
};

use arbordb::{
    access::{Reader, Writer},
    data::{AFlatten, AIdentifiable, AMut, Scalar},
    path::VPath,
    txn::WriteTxn,
    AData,
    AdbError,
    AdbResult,
    ArborDb,
    NodeKind,
    Value,
};

/// A derived struct of two fields.
#[derive(AData, Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
struct Point {
    /// The abscissa.
    x: i64,
    /// The ordinate.
    y: i64,
}

/// A derived struct with a field it stores only when that holds a value.
#[derive(AData, Clone, Debug, PartialEq)]
struct Sparse {
    /// Stored only when it holds a value.
    #[arbor(skip_store_if = "Option::is_none")]
    note:  Option<i64>,
    /// Always stored.
    count: i64,
}

/// The same, stored as a list, whose last field is the one that it stores only when that holds a value.
#[derive(AData, Clone, Debug, PartialEq)]
#[arbor(positional)]
struct SparseList {
    /// Always stored.
    count: i64,
    /// Stored only when it holds a value.
    #[arbor(skip_store_if = "Option::is_none")]
    note:  Option<i64>,
}

/// A derived struct with a list field and a map field.
#[derive(AData, Clone, Debug, PartialEq)]
struct Doc {
    /// A list.
    tags:  Vec<i64>,
    /// A map.
    attrs: BTreeMap<String, i64>,
}

/// A derived enum whose variants hold a scalar, and fields.
#[derive(AData, Clone, Debug, PartialEq)]
enum Shape {
    Line(i64),
    Rect { w: i64, h: i64 },
}

/// A flattened type written by hand, which stores the derived struct it holds as that struct does,
/// but declares none of its names: the derive of a struct that flattens it checks none at compile time.
#[derive(Clone, Debug, PartialEq)]
struct Unchecked<T>(T);

impl<T: AData> AData for Unchecked<T> {
    type Mut<'t> = T::Mut<'t>;
    type Ref<'t> = T::Ref<'t>;

    fn store<W: Writer>(&self, writer: &W, at: &VPath) -> AdbResult<()> {
        self.0.store(writer, at)
    }

    fn load<R: Reader>(reader: &R, at: &VPath) -> AdbResult<Self> {
        Ok(Self(T::load(reader, at)?))
    }
}

impl<T: AData> AFlatten for Unchecked<T> {}

/// A struct with a list field, which others flatten by hand.
#[derive(AData, Clone, Debug, PartialEq)]
struct Tagged {
    /// The list, at the name of a list of the struct that flattens this one.
    tags: Vec<i64>,
}

/// A struct with a list field, then a flattened struct with a list field of the same name.
#[derive(AData, Clone, Debug, PartialEq)]
struct TagsThenTagged {
    /// Written first.
    tags:  Vec<i64>,
    /// Written next, its list at the same name.
    #[arbor(flatten)]
    inner: Unchecked<Tagged>,
}

/// A flattened struct with a list field, then a list field of the same name.
#[derive(AData, Clone, Debug, PartialEq)]
struct TaggedThenTags {
    /// Written first.
    #[arbor(flatten)]
    inner: Unchecked<Tagged>,
    /// Written next, at the name of the list of the flattened struct.
    tags:  Vec<i64>,
}

/// A struct with a map field, which others flatten by hand.
#[derive(AData, Clone, Debug, PartialEq)]
struct Attributed {
    /// The map, at the name of a map of the struct that flattens this one.
    attrs: BTreeMap<String, i64>,
}

/// A struct with a map field, then a flattened struct with a map field of the same name.
#[derive(AData, Clone, Debug, PartialEq)]
struct AttrsThenAttributed {
    /// Written first.
    attrs: BTreeMap<String, i64>,
    /// Written next, its map at the same name.
    #[arbor(flatten)]
    inner: Unchecked<Attributed>,
}

/// A flattened struct with a map field, then a map field of the same name.
#[derive(AData, Clone, Debug, PartialEq)]
struct AttributedThenAttrs {
    /// Written first.
    #[arbor(flatten)]
    inner: Unchecked<Attributed>,
    /// Written next, at the name of the map of the flattened struct.
    attrs: BTreeMap<String, i64>,
}

/// An accessor of the caller's own, which keeps the cursor `fetch_mut` opens it on, to store through it directly.
struct Raw<'t> {
    /// The cursor.
    writer: Arc<dyn Writer + 't>,
    /// The path the accessor was opened at, the root of the value.
    base:   VPath,
}

impl AIdentifiable for Raw<'_> {
    fn path(&self) -> &VPath {
        &self.base
    }
}

impl<'t> AMut<'t> for Raw<'t> {
    fn open(writer: Arc<dyn Writer + 't>, base: VPath) -> Self {
        Self {
            writer,
            base,
        }
    }
}

/// A writer of the caller's own, which edits a value in memory: a write replaces the vnode at its path.
/// It keeps a log of the writes it makes.
#[derive(Default)]
struct Editing {
    /// The value edited.
    value:  Mutex<Value>,
    /// The writes made, in order.
    writes: Mutex<Vec<String>>,
}

impl Editing {
    /// Logs a write.
    fn log(&self, write: String) {
        self.writes.lock().unwrap().push(write);
    }

    /// A refusal of a write at `at`, which the value has no room for.
    fn no_room(at: &VPath) -> AdbError {
        AdbError::CannotAccess(format!("no room for a vnode at '{at}'"))
    }

    /// The value edited.
    fn into_value(self) -> Value {
        self.value.into_inner().unwrap()
    }
}

impl Reader for Editing {
    fn scalar_at(&self, at: &VPath) -> AdbResult<Option<Scalar>> {
        Ok(self
            .value
            .lock()
            .unwrap()
            .get_value_ref(at)
            .and_then(Value::leaf)
            .cloned())
    }

    fn kind_at(&self, at: &VPath) -> AdbResult<Option<NodeKind>> {
        Ok(self.value.lock().unwrap().get_value_ref(at).map(Value::node_kind))
    }

    fn len_at(&self, at: &VPath) -> AdbResult<usize> {
        match self.value.lock().unwrap().get_value_ref(at) {
            Some(Value::List(list)) => Ok(list.len()),
            _ => Err(AdbError::CannotAccess(format!("'{at}' is not a list"))),
        }
    }

    fn keys_at(&self, at: &VPath) -> AdbResult<Vec<String>> {
        match self.value.lock().unwrap().get_value_ref(at) {
            Some(object @ Value::Node(_)) => Ok(object.keys().map(String::from).collect()),
            _ => Err(AdbError::CannotAccess(format!("'{at}' is not an object"))),
        }
    }

    fn exists_at(&self, at: &VPath) -> AdbResult<bool> {
        Ok(self.value.lock().unwrap().get_value_ref(at).is_some())
    }
}

impl Writer for Editing {
    fn put_scalar(&self, at: &VPath, scalar: Scalar) -> AdbResult<()> {
        self.log(format!("put_scalar('{at}', {scalar:?})"));

        if !self.value.lock().unwrap().set_value(at, Value::Leaf(scalar)) {
            return Err(Self::no_room(at));
        }

        Ok(())
    }

    fn ensure_container(&self, at: &VPath, list: bool) -> AdbResult<()> {
        let (empty, kind) = if list {
            (Value::new_empty_list(), "list")
        } else {
            (Value::new_empty_node(), "object")
        };

        self.log(format!("ensure_container('{at}', {kind})"));

        let mut value = self.value.lock().unwrap();
        if value.get_value_ref(at).map(Value::node_kind) == Some(empty.node_kind()) {
            return Ok(());
        }

        if !value.set_value(at, empty) {
            return Err(Self::no_room(at));
        }

        Ok(())
    }

    fn remove(&self, at: &VPath) -> AdbResult<bool> {
        self.log(format!("remove('{at}')"));

        Ok(self.value.lock().unwrap().remove_value(at))
    }
}

/// A map of `i64`, from `(name, value)` pairs.
fn map<const N: usize>(entries: [(&str, i64); N]) -> BTreeMap<String, i64> {
    entries
        .into_iter()
        .map(|(name, value)| (name.to_string(), value))
        .collect()
}

/// The value that `data` stores, at the root of a writer of the caller's own.
fn value_of<T: AData>(data: &T) -> Value {
    let writer = Editing::default();
    data.store(&writer, &VPath::root()).unwrap();

    writer.into_value()
}

/// Stores `before` as the value at `v`, then `stored` at `at`, through the cursor that `fetch_mut` opens on `v`,
/// and returns the value `v` then holds.
fn through_a_cursor<B: AData, S: AData>(w: &WriteTxn, before: &B, at: &VPath, stored: &S) -> Value {
    w.store("v", before).unwrap();
    {
        let raw: Raw<'_> = w.fetch_mut("v").unwrap().unwrap();
        stored.store(&raw.writer, at).unwrap();
    }

    w.load_value("v").unwrap().unwrap()
}

/// Stores `before` at the root of a writer of the caller's own, then `stored` at `at`,
/// and returns the value the writer then holds.
fn through_a_writer_of_ones_own<B: AData, S: AData>(before: &B, at: &VPath, stored: &S) -> Value {
    let writer = Editing::default();
    before.store(&writer, &VPath::root()).unwrap();
    stored.store(&writer, at).unwrap();

    writer.into_value()
}

/// Asserts that `stored`, stored at `at` over the value `before` stores, leaves `expected`,
/// through the cursor of `fetch_mut` and through a writer of the caller's own.
#[track_caller]
fn assert_leaves<B: AData, S: AData>(w: &WriteTxn, before: &B, at: &VPath, stored: &S, expected: &Value) {
    assert_eq!(
        &through_a_cursor(w, before, at, stored),
        expected,
        "at '{at}', through a cursor"
    );
    assert_eq!(
        &through_a_writer_of_ones_own(before, at, stored),
        expected,
        "at '{at}', through a writer of one's own"
    );
}

/// Asserts that `stored`, stored over `before`, leaves `expected` in its place wherever the two stand:
/// at the root of a value, at a field beside another, and at an element of a list between two others,
/// which keep what they hold, as the element keeps its index.
#[track_caller]
fn assert_stored_over<B: AData + Clone, S: AData>(w: &WriteTxn, before: &B, stored: &S, expected: Value) {
    let other = value_of(before);

    assert_leaves(w, before, &VPath::root(), stored, &expected);

    let fields = BTreeMap::from([
        (String::from("field"), before.clone()),
        (String::from("other"), before.clone()),
    ]);
    let expected_fields = Value::Node(BTreeMap::from([
        (String::from("field"), expected.clone()),
        (String::from("other"), other.clone()),
    ]));

    assert_leaves(w, &fields, &VPath::root().child_name("field"), stored, &expected_fields);

    let elements = vec![before.clone(), before.clone(), before.clone()];
    let expected_elements = Value::List(vec![other.clone(), expected, other]);

    assert_leaves(w, &elements, &VPath::root().child_index(1), stored, &expected_elements);
}

/// Asserts that `stored`, stored over `before`, takes its place whole, wherever the two stand.
#[track_caller]
fn assert_replaced<B: AData + Clone, S: AData>(w: &WriteTxn, before: &B, stored: &S) {
    assert_stored_over(w, before, stored, value_of(stored));
}

/// The writes that storing `stored` over `before`, at the root of a writer of the caller's own, makes.
fn writes_over<B: AData, S: AData>(before: &B, stored: &S) -> Vec<String> {
    let writer = Editing::default();
    before.store(&writer, &VPath::root()).unwrap();
    writer.writes.lock().unwrap().clear();

    stored.store(&writer, &VPath::root()).unwrap();

    writer.writes.into_inner().unwrap()
}

#[test]
fn a_list_or_a_map_stored_over_one_that_holds_more_takes_its_place_whole() {
    let db = ArborDb::create_in_memory().unwrap();
    let table = db.open_table("t").unwrap();
    let w = table.write().unwrap();

    // None of the elements past its length survives, nor any field it does not hold.
    assert_replaced(&w, &vec![1_i64, 2, 3], &vec![9_i64]);
    assert_replaced(&w, &vec![1_i64, 2], &Vec::<i64>::new());
    assert_replaced(&w, &map([("a", 1), ("b", 2)]), &map([("c", 3)]));
    assert_replaced(&w, &map([("a", 1), ("b", 2)]), &map([("b", 5)]));
    assert_replaced(&w, &map([("a", 1)]), &map([]));

    // Nested, each list and each map takes the place of the one there, whichever holds more.
    let lists = |entries: &[(&str, &[i64])]| {
        entries
            .iter()
            .map(|(name, list)| (name.to_string(), list.to_vec()))
            .collect::<BTreeMap<_, _>>()
    };

    assert_replaced(&w, &vec![vec![1_i64, 2, 3], vec![4, 5]], &vec![vec![9_i64]]);
    assert_replaced(&w, &vec![vec![1_i64, 2, 3]], &vec![vec![9_i64], vec![8]]);
    assert_replaced(&w, &lists(&[("a", &[1, 2]), ("b", &[3])]), &lists(&[("a", &[9])]));
    assert_replaced(&w, &lists(&[("a", &[1, 2, 3])]), &lists(&[("a", &[9]), ("b", &[8])]));

    // One that holds no more than it stores is written over: each element or field takes the place of the one there.
    assert_replaced(&w, &vec![1_i64, 2], &vec![7_i64, 8]);
    assert_replaced(&w, &vec![1_i64], &vec![7_i64, 8, 9]);
    assert_replaced(&w, &map([("a", 1)]), &map([("a", 5), ("b", 6)]));

    // What the transaction holds, a commit persists.
    w.store("v", &vec![1_i64, 2, 3]).unwrap();
    {
        let raw: Raw<'_> = w.fetch_mut("v").unwrap().unwrap();
        vec![9_i64].store(&raw.writer, &VPath::root()).unwrap();
    }
    w.commit().unwrap();

    assert_eq!(table.read().unwrap().load::<Vec<i64>>("v").unwrap(), Some(vec![9]));
}

#[test]
fn a_list_or_a_map_clears_the_container_it_finds_only_when_that_holds_more() {
    // Over one that holds no more than it stores, it writes each element or field in place of the one there,
    // which a cursor patches in place when the scalar keeps its width.
    assert_eq!(
        writes_over(&vec![1_i64, 2], &vec![7_i64, 8]),
        [
            "ensure_container('', list)",
            "put_scalar('[0]', I64(7))",
            "put_scalar('[1]', I64(8))",
        ]
    );
    assert_eq!(
        writes_over(&map([("a", 1)]), &map([("a", 5)])),
        ["ensure_container('', object)", "put_scalar('a', I64(5))"]
    );

    // Over one that holds more, it clears it first: a `Null` leaf takes its place, then an empty container the leaf's.
    assert_eq!(
        writes_over(&vec![1_i64, 2, 3], &vec![9_i64]),
        [
            "ensure_container('', list)",
            "put_scalar('', Null)",
            "ensure_container('', list)",
            "put_scalar('[0]', I64(9))",
        ]
    );
    assert_eq!(
        writes_over(&map([("a", 1), ("b", 2)]), &map([("a", 5)])),
        [
            "ensure_container('', object)",
            "put_scalar('', Null)",
            "ensure_container('', object)",
            "put_scalar('a', I64(5))",
        ]
    );
}

#[test]
fn a_type_that_tells_how_many_elements_its_list_holds_takes_the_place_of_a_longer_one_whole() {
    let db = ArborDb::create_in_memory().unwrap();
    let table = db.open_table("t").unwrap();
    let w = table.write().unwrap();

    let list = |note| SparseList {
        count: 8,
        note,
    };

    // Whatever stands there: a longer list, one that is no longer, or a vnode of another kind.
    assert_list_replaces(&w, &(8_i64, 9_i64));
    assert_list_replaces(&w, &[8_i64, 9]);
    assert_list_replaces(&w, &<[i64; 0]>::default());
    assert_list_replaces(&w, &list(Some(9)));
    assert_list_replaces(&w, &list(None));

    // The field that a positional struct leaves out keeps nothing of what it held, where one in an object does:
    // the list ends before it.
    let held = SparseList {
        count: 1,
        note:  Some(2),
    };

    assert_replaced(&w, &held, &list(None));
    through_a_cursor(&w, &held, &VPath::root(), &list(None));
    assert_eq!(w.load::<SparseList>("v").unwrap(), Some(list(None)));

    // Over a list of its own length, each element takes the place of the one there, which a cursor patches in place.
    let patched = [
        "ensure_container('', list)",
        "put_scalar('[0]', I64(8))",
        "put_scalar('[1]', I64(9))",
    ];

    assert_eq!(writes_over(&(1_i64, 2_i64), &(8_i64, 9_i64)), patched);
    assert_eq!(writes_over(&[1_i64, 2], &[8_i64, 9]), patched);
    assert_eq!(writes_over(&held, &list(Some(9))), patched);
}

/// Asserts that `stored`, a value that is a list of two elements at most, takes the place of whatever stands there.
#[track_caller]
fn assert_list_replaces<S: AData>(w: &WriteTxn, stored: &S) {
    assert_replaced(w, &vec![1_i64, 2, 3], stored);
    assert_replaced(w, &vec![1_i64, 2], stored);
    assert_replaced(w, &Vec::<i64>::new(), stored);
    assert_replaced(w, &map([("a", 1)]), stored);
    assert_replaced(w, &5_i64, stored);
}

#[test]
fn a_collection_of_any_type_takes_the_place_of_what_stands_there_whole() {
    let db = ArborDb::create_in_memory().unwrap();
    let table = db.open_table("t").unwrap();
    let w = table.write().unwrap();

    // Whatever stands there: a longer list, one that is no longer, or a vnode of another kind.
    assert_list_replaces(&w, &VecDeque::from([8_i64, 9]));
    assert_list_replaces(&w, &LinkedList::from([8_i64, 9]));
    assert_list_replaces::<Box<[i64]>>(&w, &Box::from([8, 9]));
    assert_list_replaces(&w, &BinaryHeap::from([8_i64, 9]));
    assert_list_replaces(&w, &BTreeSet::from([8_i64, 9]));
    assert_list_replaces(&w, &HashSet::from([8_i64, 9]));
    assert_list_replaces(&w, &HashSet::<i64>::new());

    // Whatever its keys, a map keeps none of the fields that it does not hold.
    let held = map([("1", 1), ("10", 2), ("2", 3)]);

    assert_replaced(&w, &held, &HashMap::from([(String::from("10"), 5_i64)]));
    assert_replaced(&w, &held, &BTreeMap::from([(2_u8, 5_i64), (10, 6)]));
    assert_replaced(&w, &held, &HashMap::from([(2_u8, 5_i64), (10, 6), (1, 7), (3, 8)]));

    // Over a container that holds no more than it stores, each part takes the place of the one there.
    let patched = [
        "ensure_container('', list)",
        "put_scalar('[0]', I64(8))",
        "put_scalar('[1]', I64(9))",
    ];

    assert_eq!(writes_over(&vec![1_i64, 2], &VecDeque::from([8_i64, 9])), patched);
    assert_eq!(writes_over(&vec![1_i64, 2], &LinkedList::from([8_i64, 9])), patched);
    assert_eq!(
        writes_over(&map([("1", 1)]), &HashMap::from([(1_u8, 5_i64)])),
        ["ensure_container('', object)", "put_scalar('1', I64(5))"]
    );
}

#[test]
fn an_element_of_a_set_or_of_a_heap_takes_nothing_from_the_one_that_stood_at_its_index() {
    let db = ArborDb::create_in_memory().unwrap();
    let table = db.open_table("t").unwrap();
    let w = table.write().unwrap();

    let point = |n| Point {
        x: n,
        y: n,
    };
    let noted = |n, note| map([("x", n), ("y", n), ("note", note)]);
    let held = vec![noted(1, 1), noted(3, 3)];

    // An element of a list writes its fields into the object at its index, and leaves the others there.
    assert_stored_over(
        &w,
        &held,
        &vec![point(2), point(4)],
        value_of(&vec![noted(2, 1), noted(4, 3)]),
    );

    // The one that a set holds there is another element, whose note would so be that of the first one.
    assert_replaced(&w, &held, &BTreeSet::from([point(2), point(4)]));
    assert_replaced(&w, &held, &HashSet::from([point(2), point(4)]));
    assert_replaced(&w, &held, &BinaryHeap::from([point(2), point(4)]));

    // So the list is cleared first, though it holds fewer elements than the set.
    let cleared = |first, second| {
        [
            String::from("ensure_container('', list)"),
            String::from("put_scalar('', Null)"),
            String::from("ensure_container('', list)"),
            format!("put_scalar('[0]', I64({first}))"),
            format!("put_scalar('[1]', I64({second}))"),
        ]
    };

    assert_eq!(writes_over(&vec![1_i64], &BTreeSet::from([9_i64, 8])), cleared(8, 9));
    assert_eq!(writes_over(&vec![1_i64], &HashSet::from([9_i64, 8])), cleared(8, 9));
    assert_eq!(writes_over(&vec![1_i64], &BinaryHeap::from([8_i64, 9])), cleared(9, 8));
}

#[test]
fn a_dynamic_value_takes_the_place_of_what_stands_there_whole() {
    let db = ArborDb::create_in_memory().unwrap();
    let table = db.open_table("t").unwrap();
    let w = table.write().unwrap();

    let lists = |entries: &[(&str, &[i64])]| {
        entries
            .iter()
            .map(|(name, list)| (name.to_string(), list.to_vec()))
            .collect::<BTreeMap<_, _>>()
    };

    // Whatever the shape of either, down to the parts of the parts: an object is a map, never a struct,
    // whose fields would merge into those of the other.
    let values = [
        value_of(&5_i64),
        value_of(&None::<i64>),
        value_of(&Vec::<i64>::new()),
        value_of(&vec![1_i64, 2, 3]),
        value_of(&vec![9_i64]),
        value_of(&vec![vec![1_i64, 2, 3], vec![4]]),
        value_of(&map([])),
        value_of(&map([("a", 1), ("b", 2)])),
        value_of(&map([("b", 5), ("..", 6)])),
        value_of(&lists(&[("a", &[1, 2]), ("b", &[])])),
        value_of(&vec![map([("a", 1), ("b", 2)]), map([("c", 3)])]),
        value_of(&vec![map([("b", 5)])]),
    ];

    for before in &values {
        assert_eq!(value_of(before), *before);

        for stored in &values {
            assert_replaced(&w, before, stored);
        }
    }

    // Over a container that holds no more than it stores, each part takes the place of the one there.
    assert_eq!(
        writes_over(&values[3], &value_of(&vec![7_i64, 8, 9])),
        [
            "ensure_container('', list)",
            "put_scalar('[0]', I64(7))",
            "put_scalar('[1]', I64(8))",
            "put_scalar('[2]', I64(9))",
        ]
    );
    assert_eq!(
        writes_over(&value_of(&map([("a", 1)])), &value_of(&map([("a", 5)]))),
        ["ensure_container('', object)", "put_scalar('a', I64(5))"]
    );
}

#[test]
fn a_derived_struct_stored_over_an_object_writes_its_fields_into_it_and_leaves_the_others() {
    let db = ArborDb::create_in_memory().unwrap();
    let table = db.open_table("t").unwrap();
    let w = table.write().unwrap();

    // Its fields take the place of those of their names, and a field of another name keeps its vnode,
    // as the fields of a flattened struct merge into the object of its parent.
    let point = Point {
        x: 10,
        y: 20,
    };

    assert_stored_over(
        &w,
        &map([("x", 1), ("y", 2), ("z", 3)]),
        &point,
        value_of(&map([("x", 10), ("y", 20), ("z", 3)])),
    );

    // A field it skips keeps what it held.
    let held = Sparse {
        note:  Some(1),
        count: 1,
    };
    let skipped = Sparse {
        note:  None,
        count: 2,
    };
    let left = Sparse {
        note:  Some(1),
        count: 2,
    };

    assert_stored_over(&w, &held, &skipped, value_of(&left));

    // Its lists and its maps take the place of those there whole.
    let before = Doc {
        tags:  vec![1, 2, 3],
        attrs: map([("a", 1), ("b", 2)]),
    };
    let after = Doc {
        tags:  vec![9],
        attrs: map([("c", 3)]),
    };

    assert_replaced(&w, &before, &after);

    // Read back as the struct, what is left is the struct stored, but for a field it skips, which holds what it held.
    through_a_cursor(&w, &map([("x", 1), ("y", 2), ("z", 3)]), &VPath::root(), &point);
    assert_eq!(w.load::<Point>("v").unwrap(), Some(point));

    through_a_cursor(&w, &before, &VPath::root(), &after);
    assert_eq!(w.load::<Doc>("v").unwrap(), Some(after));

    through_a_cursor(&w, &held, &VPath::root(), &skipped);
    assert_eq!(w.load::<Sparse>("v").unwrap(), Some(left));
}

#[test]
fn a_range_stored_over_an_object_writes_the_bounds_that_it_has_into_it_and_leaves_the_rest() {
    let db = ArborDb::create_in_memory().unwrap();
    let table = db.open_table("t").unwrap();
    let w = table.write().unwrap();

    let held = map([("end", 1), ("start", 2), ("z", 3)]);
    let merged = |start, end| value_of(&map([("end", end), ("start", start), ("z", 3)]));

    assert_stored_over(&w, &held, &(10_i64..20), merged(10, 20));
    assert_stored_over(&w, &held, &(10_i64..=20), merged(10, 20));
    assert_stored_over(&w, &held, &(10_i64..), merged(10, 1));
    assert_stored_over(&w, &held, &(..20_i64), merged(2, 20));

    // It takes the place of a vnode of another kind whole, and so does a list at one of its bounds.
    assert_replaced(&w, &5_i64, &(10_i64..20));
    assert_replaced(&w, &vec![1_i64, 2, 3], &(10_i64..));
    assert_replaced(&w, &(vec![1_i64, 2]..vec![3]), &(vec![9_i64]..vec![]));
}

#[test]
fn a_derived_enum_a_scalar_or_none_stored_over_a_vnode_takes_its_place_whole() {
    let db = ArborDb::create_in_memory().unwrap();
    let table = db.open_table("t").unwrap();
    let w = table.write().unwrap();

    // A variant takes the place of another, none of whose fields survives.
    let rect = Shape::Rect {
        w: 2,
        h: 3,
    };

    assert_replaced(&w, &rect, &Shape::Line(4));
    assert_replaced(&w, &Shape::Line(4), &rect);

    // A scalar, or the `Null` leaf of `None`, takes the place of a container.
    assert_replaced(&w, &vec![1_i64, 2], &5_i64);
    assert_replaced(&w, &map([("a", 1)]), &None::<i64>);
}

#[test]
fn a_result_or_a_bound_stored_over_a_vnode_takes_its_place_whole_as_a_derived_enum_does() {
    let db = ArborDb::create_in_memory().unwrap();
    let table = db.open_table("t").unwrap();
    let w = table.write().unwrap();

    /// The variants of a `Result<Point, i64>`.
    #[derive(AData, Clone)]
    enum Outcome {
        Ok(Point),
        Err(i64),
    }

    type Standard = Result<Point, i64>;
    let point = |x, y| Point {
        x,
        y,
    };

    // A variant takes the place of another one, or of itself, and nothing of what stood there survives.
    assert_replaced(&w, &Standard::Ok(point(1, 2)), &Standard::Err(3));
    assert_replaced(&w, &Standard::Err(3), &Standard::Ok(point(1, 2)));
    assert_replaced(&w, &map([("Err", 1), ("Ok", 2), ("z", 3)]), &Standard::Ok(point(1, 2)));
    assert_replaced(&w, &Bound::Included(5_i64), &Bound::<i64>::Unbounded);
    assert_replaced(&w, &Bound::<i64>::Unbounded, &Bound::Excluded(vec![5_i64]));
    assert_replaced(&w, &map([("Included", 1), ("z", 2)]), &Bound::Included(5_i64));

    // So does one that finds a vnode of another kind.
    assert_replaced(&w, &5_i64, &Standard::Err(3));
    assert_replaced(&w, &vec![1_i64, 2], &Standard::Ok(point(1, 2)));
    assert_replaced(&w, &None::<i64>, &Bound::<i64>::Unbounded);

    // Each makes the writes of the derived enum of its variants.
    assert_eq!(
        writes_over(&Standard::Err(3), &Standard::Ok(point(1, 2))),
        writes_over(&Outcome::Err(3), &Outcome::Ok(point(1, 2)))
    );
}

#[test]
fn a_list_or_a_map_stored_where_store_placed_one_that_holds_more_is_refused_and_writes_nothing() {
    let db = ArborDb::create_in_memory().unwrap();
    let table = db.open_table("t").unwrap();
    let w = table.write().unwrap();
    w.store("v", &0_i64).unwrap();

    // A struct and the struct it flattens by hand each store a list, or a map, at one name, the second over the first.
    // Where the first holds more than the second stores, the second would clear it:
    // the in-memory writer that builds the value refuses the `Null` leaf that would take its place,
    // as it refuses any second write at a vnode, rather than drop what the first stored.
    let lists = TagsThenTagged {
        tags:  vec![1, 2],
        inner: Unchecked(Tagged {
            tags: vec![],
        }),
    };
    let lists_flattened_first = TaggedThenTags {
        inner: Unchecked(Tagged {
            tags: vec![1, 2],
        }),
        tags:  vec![],
    };
    let maps = AttrsThenAttributed {
        attrs: map([("a", 1)]),
        inner: Unchecked(Attributed {
            attrs: map([("b", 2)]),
        }),
    };
    let maps_flattened_first = AttributedThenAttrs {
        inner: Unchecked(Attributed {
            attrs: map([("b", 2)]),
        }),
        attrs: map([("a", 1)]),
    };

    let list = "unexpected vnode at 'tags': expected leaf, found list";
    let object = "unexpected vnode at 'attrs': expected leaf, found object";

    assert_eq!(w.store("v", &lists).unwrap_err().to_string(), list);
    assert_eq!(w.store("v", &lists_flattened_first).unwrap_err().to_string(), list);
    assert_eq!(w.store("v", &maps).unwrap_err().to_string(), object);
    assert_eq!(w.store("v", &maps_flattened_first).unwrap_err().to_string(), object);

    assert_eq!(w.load::<i64>("v").unwrap(), Some(0));
}
