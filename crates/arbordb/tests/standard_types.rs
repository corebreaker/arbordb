//! The types of the standard library as `AData`: what each of them is stored as, and what it loads from.
//!
//! Each is stored as the vnode that any other type of its shape is stored as, and leaves no trace of itself:
//!
//! - a collection as the list of its elements: a `VecDeque`, a `LinkedList`, a `BinaryHeap`, as a `Vec` is, and a set
//!   (`sets.rs`);
//! - a map as an object, which holds each value at the name of its key (`typed_keys.rs`);
//! - a pointer as what it holds: a `Box`, an `Rc`, an `Arc` or a `Cow`, of a value, of a slice or of a `str`;
//! - a `Reverse`, a `Wrapping` and a `Saturating` as what they hold too, and a `NonZero` as its integer;
//! - a path as its text, a `char` as a text too, and `()` as a `Null` leaf.
//!
//! So a field may change from one of these types to another of the same shape,
//! and load the values that were stored before.

use std::{
    assert_matches,
    borrow::Cow,
    cmp::Reverse,
    collections::{BTreeMap, BTreeSet, BinaryHeap, LinkedList, VecDeque},
    ffi::OsString,
    fmt::Debug,
    num::{NonZero, Saturating, Wrapping},
    path::{Path, PathBuf},
    rc::Rc,
    sync::Arc,
};

use arbordb::{
    data::{encodes_as_stored, AIdentifiable, Leaf, LeafMut, MapMut, Opt, Scalar, Seq, SeqMut},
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
    assert_loads::<Box<[i64]>>(&w, &list, Box::from([3, 1, 3]));
    assert_loads::<Rc<[i64]>>(&w, &list, Rc::from([3, 1, 3]));
    assert_loads::<Arc<[i64]>>(&w, &list, Arc::from([3, 1, 3]));
    assert_loads::<Cow<'_, [i64]>>(&w, &list, Cow::Borrowed(&[3, 1, 3]));

    // None of them loads from an object, nor from a list of elements of another type.
    let object = Value::Node(BTreeMap::from([(String::from("a"), int(1))]));
    let refusals = [
        refusal::<VecDeque<i64>>,
        refusal::<LinkedList<i64>>,
        refusal::<Box<[i64]>>,
    ];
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

    let slice: <Arc<[i64]> as AData>::Ref<'_> = r.fetch("queue").unwrap().unwrap();
    assert!(slice.get(3).unwrap().is_none());
}

#[test]
fn a_nonzero_is_stored_as_its_integer_and_loads_from_any_but_0() {
    let table = table();
    let w = table.write().unwrap();
    let nonzero = |integer: i64| NonZero::new(integer).unwrap();

    assert_round_trips(&w, nonzero(-5), &int(-5));
    assert_round_trips(&w, vec![nonzero(1), nonzero(2)], &integers([1, 2]));
    assert_round_trips(&w, Some(nonzero(5)), &int(5));
    assert_loads(&w, &Value::Leaf(Scalar::Null), None::<NonZero<i64>>);

    // An integer that is 0 is none, even in an option, nor is one of another type.
    for (found, scalar) in [("zero", int(0)), ("u8", Value::Leaf(Scalar::U8(5))), ("str", text("5"))] {
        let expected = format!("type mismatch: expected nonzero_i64, found {found}");

        assert_eq!(refusal::<NonZero<i64>>(&w, &scalar), expected);
        assert_eq!(refusal::<Option<NonZero<i64>>>(&w, &scalar), expected);
    }

    w.store("v", &5_i64).unwrap();
    {
        let leaf: LeafMut<'_, NonZero<i64>> = w.fetch_mut("v").unwrap().unwrap();
        assert_eq!(leaf.get().unwrap(), nonzero(5));
        leaf.set(&nonzero(6)).unwrap();
    }

    assert_eq!(w.load("v").unwrap(), Some(6_i64));
    assert_eq!(w.get_as::<NonZero<i64>>("v", "").unwrap(), Some(nonzero(6)));
}

#[test]
fn a_path_is_stored_as_its_text_whatever_holds_it() {
    let table = table();
    let w = table.write().unwrap();

    // The separators stay as they are, whichever platform reads them.
    for stored in ["", "a", "a/b.txt", r"C:\a\..\b", "/", "a//b/", "\u{E9}/[0]"] {
        let (path, value) = (Path::new(stored), text(stored));

        assert_round_trips(&w, path.to_path_buf(), &value);
        assert_round_trips::<Box<Path>>(&w, Box::from(path), &value);
        assert_round_trips::<Rc<Path>>(&w, Rc::from(path), &value);
        assert_round_trips::<Arc<Path>>(&w, Arc::from(path), &value);
        assert_round_trips::<Cow<'_, Path>>(&w, Cow::Borrowed(path), &value);

        let loaded = w.load::<PathBuf>("v").unwrap().unwrap();
        assert_eq!(loaded.to_str(), Some(stored));
        assert_loads(&w, &value, String::from(stored));
    }

    assert_eq!(
        refusal::<PathBuf>(&w, &int(5)),
        "type mismatch: expected str, found i64"
    );

    // Its accessors read the text, and write another one.
    w.store("v", &PathBuf::from("a/b")).unwrap();
    {
        let leaf: LeafMut<'_, String> = w.fetch_mut::<<PathBuf as AData>::Mut<'_>>("v").unwrap().unwrap();
        assert_eq!(leaf.get().unwrap(), "a/b");
        leaf.set(&String::from("c")).unwrap();
    }

    let leaf: Leaf<'_, String> = w.fetch::<<Arc<Path> as AData>::Ref<'_>>("v").unwrap().unwrap();
    assert_eq!(leaf.get().unwrap(), "c");
}

/// A path that is not UTF-8.
fn not_utf8() -> PathBuf {
    let name: OsString = cfg_select! {
        windows => std::os::windows::ffi::OsStringExt::from_wide(&[0x61, 0xD800]),
        _ => std::os::unix::ffi::OsStringExt::from_vec(vec![b'a', 0xFF]),
    };

    PathBuf::from(name)
}

#[test]
fn a_path_that_is_not_utf8_is_refused_at_its_place_in_the_value() {
    let table = table();
    let w = table.write().unwrap();
    let path = not_utf8();

    let before = BTreeMap::from([(String::from("home"), PathBuf::from("a"))]);
    w.store("v", &before).unwrap();

    // Whether the value writes its bytes straight away, or goes through a tree in memory.
    let as_list = (1_i64, vec![Cow::Borrowed(path.as_path())]);
    for refused in [
        w.store("v", &as_list),
        encodes_as_stored(&as_list).map(drop),
        w.store("v", &(1_i64, [Some(Box::<Path>::from(path.as_path()))])),
    ] {
        assert_eq!(
            refused.unwrap_err().to_string(),
            "the path at '[1][0]' is not UTF-8: a value stores the text of a path"
        );
    }
    assert_matches!(w.store("v", &path), Err(AdbError::NotUtf8(at)) if at == VPath::root());

    {
        let map: MapMut<'_, PathBuf> = w.fetch_mut("v").unwrap().unwrap();
        for key in ["home", "work"] {
            assert_matches!(map.insert(key, &path), Err(AdbError::NotUtf8(at)) if at.to_string() == key);
        }
    }

    // Nothing is written.
    assert_eq!(w.load("v").unwrap(), Some(before));
}

/// What `AData` stores for these types is what Serde does: each API loads the values of the other.
#[cfg(feature = "serde")]
#[test]
fn a_wrapper_an_integer_or_a_path_is_stored_alike_through_adata_and_through_serde() {
    let table = table();
    let w = table.write().unwrap();

    macro_rules! assert_alike {
        ($($typed:expr),+ $(,)?) => {$({
            let typed = $typed;
            w.store("typed", &typed).unwrap();
            w.store_serde_value("serde", &typed).unwrap();

            assert_eq!(w.load_value("typed").unwrap(), w.load_value("serde").unwrap());
            assert_eq!(w.load("serde").unwrap().as_ref(), Some(&typed));
            assert_eq!(w.load_serde_value("typed").unwrap().as_ref(), Some(&typed));
        })+};
    }

    assert_alike!(
        Reverse(vec![5_i64]),
        Wrapping(5_u8),
        Saturating(-5_i32),
        NonZero::new(5_i64).unwrap(),
        PathBuf::from("a/b"),
        Box::<Path>::from(Path::new("a/b")),
    );

    // Serde refuses what `AData` does.
    assert_matches!(w.store_serde_value("v", &not_utf8()), Err(AdbError::Serde(_)));
}

#[test]
fn a_char_is_stored_as_a_text_of_one_character() {
    let table = table();
    let w = table.write().unwrap();

    for (character, stored) in [('a', "a"), ('é', "é"), ('\u{1F333}', "🌳"), ('\0', "\0"), ('/', "/")] {
        assert_round_trips(&w, character, &text(stored));
    }

    // A text of any other length is none, nor is a scalar of another type.
    for (found, scalar) in [
        ("str", text("")),
        ("str", text("ab")),
        ("str", text("e\u{301}")),
        ("u32", Value::Leaf(Scalar::U32(97))),
        ("null", Value::Leaf(Scalar::Null)),
    ] {
        assert_eq!(
            refusal::<char>(&w, &scalar),
            format!("type mismatch: expected char, found {found}"),
            "{scalar:?}"
        );
    }

    w.store("v", &'a').unwrap();
    {
        let leaf: LeafMut<'_, char> = w.fetch_mut("v").unwrap().unwrap();
        assert_eq!(leaf.get().unwrap(), 'a');
        leaf.set(&'b').unwrap();
    }

    assert_eq!(w.load("v").unwrap(), Some('b'));
    assert_eq!(w.get_as::<char>("v", "").unwrap(), Some('b'));
}

#[test]
fn the_unit_type_is_stored_as_a_null_leaf() {
    let table = table();
    let w = table.write().unwrap();
    let null = Value::Leaf(Scalar::Null);

    assert_round_trips(&w, (), &null);
    assert_round_trips(&w, vec![(), ()], &Value::List(vec![null.clone(), null.clone()]));

    // It needs its leaf, and no other scalar is one.
    assert_eq!(refusal::<()>(&w, &int(0)), "type mismatch: expected unit, found i64");
    assert_eq!(
        refusal::<()>(&w, &Value::new_empty_list()),
        "unexpected vnode at '': expected leaf, found list"
    );

    // Its accessor puts its leaf in place of any other, and reads it alone.
    w.store("unit", &1_i64).unwrap();
    {
        let unit: LeafMut<'_, ()> = w.fetch_mut("unit").unwrap().unwrap();
        assert_matches!(unit.get(), Err(AdbError::TypeMismatch { .. }));
        unit.set(&()).unwrap();
    }

    let unit: Leaf<'_, ()> = w.fetch("unit").unwrap().unwrap();
    unit.get().unwrap();
    assert_eq!(w.load_value("unit").unwrap().as_ref(), Some(&null));

    // An option stores its `None` as such a leaf: a `Some` that holds nothing more loads as one.
    assert_stored(&w, &Some(()), &null);
    assert_eq!(w.load::<Option<()>>("v").unwrap(), Some(None));
}

#[test]
fn a_pointer_is_stored_as_what_it_holds() {
    let table = table();
    let w = table.write().unwrap();
    let entries = BTreeMap::from([(String::from("a"), 1_i64)]);
    let object = Value::Node(BTreeMap::from([(String::from("a"), int(1))]));

    // A value of any type.
    assert_round_trips(&w, Box::new(5_i64), &int(5));
    assert_round_trips(&w, Rc::new(entries.clone()), &object);
    assert_round_trips(&w, Arc::new(vec![Box::new(1_i64), Box::new(2)]), &integers([1, 2]));
    assert_round_trips(&w, Cow::<'_, i64>::Owned(5), &int(5));
    assert_round_trips(&w, Cow::Borrowed(&entries), &object);
    assert_round_trips(&w, Some(Box::new(Some(Rc::new(5_i64)))), &int(5));

    // A text, as a `String` is.
    assert_round_trips::<Box<str>>(&w, Box::from("text"), &text("text"));
    assert_round_trips::<Rc<str>>(&w, Rc::from("text"), &text("text"));
    assert_round_trips::<Arc<str>>(&w, Arc::from("text"), &text("text"));
    assert_round_trips::<Cow<'_, str>>(&w, Cow::Borrowed("text"), &text("text"));
    assert_loads(&w, &text("text"), String::from("text"));

    // A slice, as a `Vec` is.
    assert_round_trips::<Box<[i64]>>(&w, Box::from([1, 2]), &integers([1, 2]));
    assert_round_trips::<Rc<[i64]>>(&w, Rc::from([1, 2]), &integers([1, 2]));
    assert_round_trips::<Arc<[i64]>>(&w, Arc::from([]), &integers([]));
    assert_round_trips::<Cow<'_, [i64]>>(&w, Cow::Borrowed(&[1, 2]), &integers([1, 2]));

    assert_eq!(
        refusal::<Arc<str>>(&w, &int(5)),
        "type mismatch: expected str, found i64"
    );
}

#[test]
fn a_cow_borrows_what_it_stores_and_owns_what_it_loads() {
    let table = table();
    let w = table.write().unwrap();

    let (title, lines) = (String::from("notes"), vec![1_i64, 2]);
    w.store("title", &Cow::Borrowed(title.as_str())).unwrap();
    w.store("lines", &Cow::Borrowed(lines.as_slice())).unwrap();
    w.store("whole", &Cow::Borrowed(&lines)).unwrap();
    drop((title, lines));

    assert_matches!(w.load::<Cow<'static, str>>("title").unwrap(), Some(Cow::Owned(title)) if title == "notes");
    assert_matches!(w.load::<Cow<'static, [i64]>>("lines").unwrap(), Some(Cow::Owned(lines)) if lines == [1, 2]);
    assert_matches!(w.load::<Cow<'static, Vec<i64>>>("whole").unwrap(), Some(Cow::Owned(lines)) if lines == [1, 2]);
}

#[test]
fn a_shared_value_is_stored_wherever_it_stands_and_loads_as_one_pointer_for_each_place() {
    let table = table();
    let w = table.write().unwrap();
    let shared = Rc::new(String::from("twice"));

    w.store("v", &[Rc::clone(&shared), shared]).unwrap();
    assert_eq!(
        w.load_value("v").unwrap(),
        Some(Value::List(vec![text("twice"), text("twice")]))
    );

    let [first, second] = w.load::<[Rc<String>; 2]>("v").unwrap().unwrap();
    assert_eq!(first, second);
    assert!(!Rc::ptr_eq(&first, &second));
}

#[test]
fn the_accessors_of_a_pointer_are_those_of_what_it_holds() {
    let table = table();

    {
        let w = table.write().unwrap();
        w.store("name", &Arc::<str>::from("alice")).unwrap();
        w.store("scores", &Box::new(vec![1_i64, 2])).unwrap();
        w.store("note", &Some(Cow::Borrowed("draft"))).unwrap();

        {
            let name: <Arc<str> as AData>::Mut<'_> = w.fetch_mut("name").unwrap().unwrap();
            assert_eq!(name.get().unwrap(), "alice");
            name.set(&String::from("bob")).unwrap();

            let scores: <Box<Vec<i64>> as AData>::Mut<'_> = w.fetch_mut("scores").unwrap().unwrap();
            scores.push(&3).unwrap();
        }

        w.commit().unwrap();
    }

    let r = table.read().unwrap();
    let name: Leaf<'_, String> = r.fetch::<<Rc<str> as AData>::Ref<'_>>("name").unwrap().unwrap();
    assert_eq!(name.get().unwrap(), "bob");

    let scores: Seq<'_, i64> = r.fetch::<<Rc<Vec<i64>> as AData>::Ref<'_>>("scores").unwrap().unwrap();
    assert_eq!(scores.len().unwrap(), 3);

    let note: Opt<'_, Cow<'_, str>> = r.fetch("note").unwrap().unwrap();
    let note = note.get().unwrap().unwrap();
    assert_eq!(note.get().unwrap(), "draft");
    assert_eq!(note.path(), &VPath::root());
}

#[test]
fn a_wrapper_is_stored_as_what_it_holds() {
    let table = table();
    let w = table.write().unwrap();
    let entries = BTreeMap::from([(String::from("a"), 1_i64)]);
    let object = Value::Node(BTreeMap::from([(String::from("a"), int(1))]));

    // A value of any type.
    assert_round_trips(&w, Reverse(5_i64), &int(5));
    assert_round_trips(&w, Wrapping(5_i64), &int(5));
    assert_round_trips(&w, Saturating(5_i64), &int(5));
    assert_round_trips(&w, Reverse(String::from("text")), &text("text"));
    assert_round_trips(&w, Reverse(entries), &object);
    assert_round_trips(&w, Reverse(Some(Wrapping(5_i64))), &int(5));
    assert_loads(&w, &int(5), Reverse(Box::new(Saturating(5_i64))));

    assert_eq!(
        refusal::<Reverse<Wrapping<Saturating<i64>>>>(&w, &text("5")),
        "type mismatch: expected i64, found str"
    );

    // A heap that gives its least element first is stored from it, and a set in the order that a `Reverse` has.
    let mut waiting = BinaryHeap::from([Reverse(3_i64), Reverse(1), Reverse(2)]);
    assert_stored(&w, &waiting, &integers([1, 2, 3]));
    assert_eq!(waiting.pop(), Some(Reverse(1)));
    assert_eq!(
        w.load::<BinaryHeap<Reverse<i64>>>("v").unwrap().unwrap().peek(),
        Some(&Reverse(1))
    );
    assert_round_trips(
        &w,
        BTreeSet::from([Reverse(1_i64), Reverse(3), Reverse(2)]),
        &integers([3, 2, 1]),
    );

    // Its accessors are those of what it holds.
    w.store("total", &Wrapping(1_i64)).unwrap();
    {
        let total: <Wrapping<i64> as AData>::Mut<'_> = w.fetch_mut::<LeafMut<'_, i64>>("total").unwrap().unwrap();
        total.set(&(total.get().unwrap() + 1)).unwrap();
    }

    let total: Leaf<'_, i64> = w.fetch::<<Reverse<i64> as AData>::Ref<'_>>("total").unwrap().unwrap();
    assert_eq!(total.get().unwrap(), 2);
}

#[test]
fn a_type_that_holds_another_one_in_place_tells_the_derive_what_that_one_does() {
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

    /// Asserts so of each type that holds a `T` in place.
    #[track_caller]
    fn assert_told_alike<T: AData + Clone + 'static>() {
        assert_eq!(told::<Reverse<T>>(), told::<T>());
        assert_eq!(told::<Wrapping<T>>(), told::<T>());
        assert_eq!(told::<Saturating<T>>(), told::<T>());
        assert_eq!(told::<Cow<'static, T>>(), told::<T>());
    }

    assert_told_alike::<i64>();
    assert_told_alike::<Option<i64>>();
    assert_told_alike::<Vec<i64>>();

    // A pointer tells less of what it holds to another one, which may hold it in turn.
    assert_told_alike::<Box<i64>>();
    assert_told_alike::<Box<Vec<i64>>>();
}

/// The types that the derive reads, whose fields are of the types of the standard library.
#[cfg(feature = "derive")]
mod derived {
    use std::collections::{HashMap, HashSet};

    use super::*;

    /// An order, as another struct holds it.
    #[derive(AData, Clone, Debug, PartialEq)]
    struct Order {
        id:  String,
        qty: i64,
    }

    /// A trade, whose fields hold each a value in place.
    #[derive(AData, Debug, PartialEq)]
    struct Trade {
        order:  Order,
        symbol: String,
        prices: Vec<i64>,
        fees:   Vec<i64>,
        tags:   Vec<String>,
        notes:  BTreeMap<String, String>,
        side:   String,
    }

    /// The same trade, once each of its fields has taken another type of the same shape.
    #[derive(AData, Debug, PartialEq)]
    struct Rewritten {
        order:  Box<Order>,
        symbol: Arc<str>,
        prices: VecDeque<i64>,
        fees:   Rc<[i64]>,
        tags:   HashSet<String>,
        notes:  HashMap<Box<str>, Cow<'static, str>>,
        side:   char,
    }

    #[test]
    fn a_field_takes_another_type_of_the_same_shape_and_loads_the_values_stored_before() {
        let table = table();
        let w = table.write().unwrap();
        let order = Order {
            id:  String::from("o1"),
            qty: 2,
        };

        let trade = Trade {
            order:  order.clone(),
            symbol: String::from("ABC"),
            prices: vec![3, 1],
            fees:   vec![5],
            tags:   vec![String::from("a"), String::from("b")],
            notes:  BTreeMap::from([(String::from("k"), String::from("v"))]),
            side:   String::from("b"),
        };

        let rewritten = Rewritten {
            order:  Box::new(order),
            symbol: Arc::from("ABC"),
            prices: VecDeque::from([3, 1]),
            fees:   Rc::from([5]),
            tags:   HashSet::from([String::from("a"), String::from("b")]),
            notes:  HashMap::from([(Box::from("k"), Cow::Borrowed("v"))]),
            side:   'b',
        };

        // Each loads what the other stored, down to the same bytes.
        w.store("before", &trade).unwrap();
        w.store("after", &rewritten).unwrap();
        assert_eq!(w.load_value("before").unwrap(), w.load_value("after").unwrap());
        assert_eq!(w.load("before").unwrap(), Some(rewritten));
        assert_eq!(w.load("after").unwrap(), Some(trade));

        // The accessor of the struct opens those of what its pointers hold.
        let accessor: ArborRewritten<'_> = w.fetch("before").unwrap().unwrap();
        assert_eq!(accessor.order().qty().get().unwrap(), 2);
        assert_eq!(accessor.symbol().get().unwrap(), "ABC");
        assert_eq!(accessor.fees().get(0).unwrap().unwrap().get().unwrap(), 5);
        assert!(accessor.tags().contains(&String::from("b")).unwrap());
        assert_eq!(accessor.notes().get("k").unwrap().unwrap().get().unwrap(), "v");
        assert_eq!(accessor.side().get().unwrap(), 'b');
    }

    /// A type that holds itself behind each pointer, and in each collection.
    #[derive(AData, Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
    enum Shape {
        Unit(()),
        Boxed(Box<Shape>),
        Shared(Rc<Shape>),
        Synced(Arc<Shape>),
        Slice(Box<[Shape]>),
        Queue(VecDeque<Shape>),
        Linked(LinkedList<Shape>),
        Sorted(BTreeSet<Shape>),
        Keyed(BTreeMap<u32, Shape>),
        Next { next: Option<Box<Shape>> },
    }

    // The shape holds itself behind each pointer, an `Rc` among them, so its `Arc` serves this thread alone.
    #[allow(clippy::arc_with_non_send_sync)]
    #[test]
    fn a_type_holds_values_of_itself_behind_a_pointer_or_in_a_collection() {
        let table = table();
        let w = table.write().unwrap();
        let unit = || Shape::Unit(());

        let shape = Shape::Next {
            next: Some(Box::new(Shape::Sorted(BTreeSet::from([
                Shape::Boxed(Box::new(unit())),
                Shape::Shared(Rc::new(unit())),
                Shape::Synced(Arc::new(unit())),
                Shape::Slice(Box::from([unit(), unit()])),
                Shape::Queue(VecDeque::from([unit()])),
                Shape::Linked(LinkedList::from([unit()])),
                Shape::Keyed(BTreeMap::from([(7, unit())])),
                Shape::Next {
                    next: None,
                },
            ])))),
        };

        w.store("v", &shape).unwrap();
        assert!(encodes_as_stored(&shape).unwrap());
        assert_eq!(w.load("v").unwrap(), Some(shape));
    }

    /// An expression that holds others: one bare, in a variant which is then stored as the expression that it holds.
    #[derive(AData, Clone, Debug, PartialEq)]
    #[arbor(untagged)]
    enum Expr {
        Number(i64),
        Neg(Box<Expr>),
        Sum { left: Box<Expr>, right: Arc<Expr> },
        Text(String),
    }

    #[test]
    fn an_untagged_enum_holds_itself_bare_in_a_box() {
        let table = table();
        let w = table.write().unwrap();

        // A negation is stored as what it holds, and so loads as it.
        let negation = Expr::Neg(Box::new(Expr::Number(3)));
        w.store("v", &negation).unwrap();
        assert_eq!(w.load("v").unwrap(), Some(Expr::Number(3)));

        // The `load` of the box comes back to that of the enum, at the same vnode: the next variants are tried.
        for expr in [
            Expr::Text(String::from("x")),
            Expr::Sum {
                left:  Box::new(Expr::Text(String::from("x"))),
                right: Arc::new(Expr::Number(1)),
            },
        ] {
            w.store("v", &expr).unwrap();
            assert_eq!(w.load("v").unwrap(), Some(expr));
        }

        // No variant takes a list, and nothing loads from where nothing stands.
        w.store_value("v", &Value::new_empty_list()).unwrap();
        assert_matches!(w.load::<Expr>("v"), Err(AdbError::VariantNotFound { .. }));

        w.store_value("v", &Value::Node(BTreeMap::from([(String::from("left"), int(1))])))
            .unwrap();
        assert_matches!(w.load::<Expr>("v"), Err(AdbError::VariantNotFound { .. }));
    }

    /// What several documents share.
    #[derive(AData, Clone, Debug, PartialEq)]
    struct Meta {
        author: String,
        year:   i64,
    }

    /// A document that merges into its own object what a pointer to it, or a wrapper of it, holds.
    #[derive(AData, Debug, PartialEq)]
    struct Doc<P> {
        title: String,
        #[arbor(flatten)]
        meta:  P,
    }

    #[test]
    fn a_pointer_or_a_wrapper_merges_into_the_object_of_its_parent_where_what_it_holds_does() {
        let table = table();
        let w = table.write().unwrap();
        let meta = Meta {
            author: String::from("me"),
            year:   2026,
        };

        let expected = Value::Node(BTreeMap::from([
            (String::from("author"), text("me")),
            (String::from("title"), text("t")),
            (String::from("year"), int(2026)),
        ]));

        macro_rules! assert_merges {
            ($($pointer:expr),+) => {$({
                let doc = Doc {
                    title: String::from("t"),
                    meta:  $pointer,
                };

                assert_round_trips(&w, doc, &expected);
            })+};
        }

        assert_merges!(
            Box::new(meta.clone()),
            Rc::new(meta.clone()),
            Arc::new(meta.clone()),
            Cow::Borrowed(&meta),
            Box::new(Rc::new(meta.clone())),
            Reverse(meta.clone()),
            Wrapping(meta.clone()),
            Saturating(Box::new(meta.clone()))
        );
    }

    /// A trade, whose fields each hold the scalar that a type of the standard library stores.
    #[derive(AData, Debug, PartialEq)]
    #[arbor(index(name = "by_symbol", columns(symbol, side)))]
    #[arbor(index(name = "by_limit", columns(limit)))]
    #[arbor(index(name = "by_rank", columns(rank)))]
    #[arbor(index(name = "by_rank_down", columns(rank desc)))]
    #[arbor(index(name = "by_lots", columns(lots)))]
    #[arbor(index(name = "by_file", columns(file)))]
    struct Indexed {
        id:     Rc<i64>,
        symbol: Arc<str>,
        side:   char,
        limit:  Option<Box<i64>>,
        rank:   Reverse<i64>,
        lots:   NonZero<i64>,
        file:   PathBuf,
    }

    #[test]
    fn a_column_reads_the_scalar_that_each_of_these_types_is_stored_as() {
        let table = table();
        table.create_indexes::<Indexed>("*").unwrap();

        let w = table.write().unwrap();
        for (path, id, symbol, side, limit, file) in [
            ("a", 1, "x", 's', None, "a/b"),
            ("b", 2, "x", 'b', Some(5), "a-b"),
            ("c", 3, "w", 'b', Some(4), "a"),
        ] {
            let trade = Indexed {
                id: Rc::new(id),
                symbol: Arc::from(symbol),
                side,
                limit: limit.map(Box::new),
                rank: Reverse(id),
                lots: NonZero::new(id - 4).unwrap(),
                file: PathBuf::from(file),
            };

            w.store(path, &trade).unwrap();
        }

        let ids = |index: &str| {
            let found: Vec<Indexed> = w.find(index, &[]).unwrap();

            found.iter().map(|trade| *trade.id).collect::<Vec<_>>()
        };

        assert_eq!(ids("by_symbol"), [3, 2, 1]);
        assert_eq!(ids("by_limit"), [1, 3, 2]);
        assert_eq!(ids("by_lots"), [1, 2, 3]);

        // The order of an index is that of the scalars, whatever that of the type: its column tells the direction.
        assert_eq!(ids("by_rank"), [1, 2, 3]);
        assert_eq!(ids("by_rank_down"), [3, 2, 1]);
        assert_eq!(ids("by_file"), [3, 2, 1]);
        assert!(Path::new("a/b") < Path::new("a-b"));
    }

    /// A struct whose field of each type of the standard library is a later addition.
    #[derive(AData, Debug, PartialEq)]
    struct Extended {
        n:     i64,
        #[arbor(default)]
        queue: VecDeque<i64>,
        #[arbor(default)]
        set:   HashSet<i64>,
        #[arbor(default)]
        map:   HashMap<i64, i64>,
        #[arbor(default)]
        unit:  (),
        next:  Option<Box<Extended>>,
    }

    #[test]
    fn a_field_missing_from_a_value_loads_by_its_default_alone() {
        let table = table();
        let w = table.write().unwrap();
        w.store_value("v", &Value::Node(BTreeMap::from([(String::from("n"), int(1))])))
            .unwrap();

        assert_eq!(
            w.load("v").unwrap(),
            Some(Extended {
                n:     1,
                queue: VecDeque::new(),
                set:   HashSet::new(),
                map:   HashMap::new(),
                unit:  (),
                next:  None,
            })
        );

        // Without a default, each of these types needs its vnode, as any other does.
        let refusals = [
            w.load::<Held<VecDeque<i64>>>("v").map(drop),
            w.load::<Held<LinkedList<i64>>>("v").map(drop),
            w.load::<Held<BinaryHeap<i64>>>("v").map(drop),
            w.load::<Held<HashSet<i64>>>("v").map(drop),
            w.load::<Held<HashMap<i64, i64>>>("v").map(drop),
            w.load::<Held<Box<i64>>>("v").map(drop),
            w.load::<Held<Rc<[i64]>>>("v").map(drop),
            w.load::<Held<Arc<str>>>("v").map(drop),
            w.load::<Held<Cow<'_, str>>>("v").map(drop),
            w.load::<Held<Reverse<i64>>>("v").map(drop),
            w.load::<Held<NonZero<u8>>>("v").map(drop),
            w.load::<Held<PathBuf>>("v").map(drop),
            w.load::<Held<Arc<Path>>>("v").map(drop),
            w.load::<Held<char>>("v").map(drop),
            w.load::<Held<()>>("v").map(drop),
        ];

        for refused in refusals {
            assert_matches!(refused, Err(AdbError::PathNotFound(at)) if at.to_string() == "at");
        }

        // An option behind a pointer, or in a wrapper, may be missing, as an option may.
        assert_eq!(
            w.load("v").unwrap(),
            Some(Held {
                at: Box::new(None::<i64>),
            })
        );
        assert_eq!(
            w.load("v").unwrap(),
            Some(Held {
                at: Reverse(None::<i64>),
            })
        );
    }

    #[test]
    fn a_struct_that_holds_nothing_but_an_option_behind_a_pointer_or_in_a_wrapper_needs_an_object() {
        let table = table();
        let w = table.write().unwrap();

        // Its field is merely missing below a leaf or a list, which would load as the struct with no error.
        for vnode in [int(1), integers([1])] {
            w.store_value("v", &vnode).unwrap();

            let refusals = [
                w.load::<Held<Option<i64>>>("v").map(drop),
                w.load::<Held<Box<Option<i64>>>>("v").map(drop),
                w.load::<Held<Rc<Option<i64>>>>("v").map(drop),
                w.load::<Held<Arc<Option<i64>>>>("v").map(drop),
                w.load::<Held<Cow<'_, Option<i64>>>>("v").map(drop),
                w.load::<Held<Box<Cow<'_, Option<i64>>>>>("v").map(drop),
                w.load::<Held<Reverse<Option<i64>>>>("v").map(drop),
                w.load::<Held<Box<Wrapping<Option<i64>>>>>("v").map(drop),
            ];

            for refused in refusals {
                assert_matches!(refused, Err(AdbError::UnexpectedNode { .. }), "{vnode:?}");
            }
        }
    }

    /// A `T` in the field `at` of a value.
    #[derive(AData, Debug, PartialEq)]
    struct Held<T> {
        at: T,
    }
}
