//! A vnode put in place of an element of a list keeps its index, and the elements after it keep theirs.
//!
//! `OptMut::set`, `OptMut::clear` and `DocumentMut::set` put a value in place of the vnode at their path,
//! and the `store` of a derived enum clears the vnode at its path before it writes its variant,
//! so that nothing of what they replace survives.
//! At an element of a list, removing that vnode would shift the elements after it,
//! and the value would then land on the next one, which it would replace, or merge with:
//! the element is replaced in its place instead, through a mutable accessor from `fetch_mut`,
//! as through a writer of the caller's own.

#![cfg(feature = "derive")]

use std::{
    fmt::Debug,
    sync::{Arc, Mutex},
};

use arbordb::{
    access::{Reader, Writer},
    data::{AIdentifiable, AMut, DocumentMut, Seq, SeqMut, Scalar},
    path::VPath,
    txn::WriteTxn,
    AData,
    AdbError,
    AdbResult,
    ArborDb,
    NodeKind,
    Value,
};

/// A derived struct that an option holds.
#[derive(AData, Clone, Debug, PartialEq)]
struct Point {
    /// The abscissa.
    x: i64,
    /// The ordinate.
    y: i64,
}

/// A derived enum that an option holds, whose variants hold nothing, a scalar, and fields.
#[derive(AData, Clone, Debug, PartialEq)]
enum Shape {
    Dot,
    Line(i64),
    Rect { w: i64, h: i64 },
}

/// The first, a middle and the last index of the lists of four elements each test edits.
const INDEXES: [usize; 3] = [0, 1, 3];

/// A writer of the caller's own, which edits a value in memory: a write replaces the vnode at its path.
#[derive(Default)]
struct Editing {
    /// The value edited.
    value: Mutex<Value>,
}

impl Editing {
    /// A refusal of a write at `at`, which the value has no room for.
    fn no_room(at: &VPath) -> AdbError {
        AdbError::CannotAccess(format!("no room for a vnode at '{at}'"))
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
        if !self.value.lock().unwrap().set_value(at, Value::Leaf(scalar)) {
            return Err(Self::no_room(at));
        }

        Ok(())
    }

    fn ensure_container(&self, at: &VPath, list: bool) -> AdbResult<()> {
        let empty = if list {
            Value::new_empty_list()
        } else {
            Value::new_empty_node()
        };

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
        Ok(self.value.lock().unwrap().remove_value(at))
    }
}

/// An accessor of the caller's own, which keeps the writer `fetch_mut` opens it on, to store through it directly.
struct Raw<'t> {
    /// The writer.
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

/// The path of the element at `index` of a list stored as the whole value.
fn element(index: usize) -> VPath {
    VPath::root().child_index(index as u64)
}

/// `elements`, each in an option.
fn options<T: Clone>(elements: &[T; 4]) -> Vec<Option<T>> {
    elements.iter().cloned().map(Some).collect()
}

/// Sets the option at each of [`INDEXES`] of a list of `elements` to `value`, then clears it,
/// through a mutable accessor from `fetch_mut`, and asserts that each write replaces that element alone.
fn assert_options_replaced_in_place_through_a_cursor<T>(w: &WriteTxn, elements: &[T; 4], value: &T)
where
    T: AData + Clone + Debug + PartialEq, {
    for index in INDEXES {
        let mut expected = options(elements);
        w.store("v", &expected).unwrap();

        {
            let list: SeqMut<'_, Option<T>> = w.fetch_mut("v").unwrap().unwrap();
            list.get(index).unwrap().unwrap().set(Some(value)).unwrap();
        }

        expected[index] = Some(value.clone());
        assert_eq!(
            w.load::<Vec<Option<T>>>("v").unwrap(),
            Some(expected.clone()),
            "an option set at [{index}]"
        );

        {
            let list: SeqMut<'_, Option<T>> = w.fetch_mut("v").unwrap().unwrap();
            list.get(index).unwrap().unwrap().clear().unwrap();
        }

        expected[index] = None;
        assert_eq!(
            w.load::<Vec<Option<T>>>("v").unwrap(),
            Some(expected),
            "an option cleared at [{index}]"
        );
    }
}

/// Sets the option at each of [`INDEXES`] of a list of `elements` to `value`, then clears it,
/// through an accessor over a writer of the caller's own, and asserts that each write replaces that element alone.
fn assert_options_replaced_in_place_through_a_writer_of_ones_own<T>(elements: &[T; 4], value: &T)
where
    T: AData + Clone + Debug + PartialEq, {
    for index in INDEXES {
        let mut expected = options(elements);
        let writer = Arc::new(Editing::default());
        expected.store(&*writer, &VPath::root()).unwrap();

        let list: SeqMut<'_, Option<T>> = AMut::open(Arc::clone(&writer) as Arc<dyn Writer>, VPath::root());
        list.get(index).unwrap().unwrap().set(Some(value)).unwrap();

        expected[index] = Some(value.clone());
        assert_eq!(
            Vec::<Option<T>>::load(&*writer, &VPath::root()).unwrap(),
            expected,
            "an option set at [{index}]"
        );

        list.get(index).unwrap().unwrap().clear().unwrap();

        expected[index] = None;
        assert_eq!(
            Vec::<Option<T>>::load(&*writer, &VPath::root()).unwrap(),
            expected,
            "an option cleared at [{index}]"
        );
    }
}

/// Four points.
fn points() -> [Point; 4] {
    [(1, 2), (3, 4), (5, 6), (7, 8)].map(|(x, y)| Point {
        x,
        y,
    })
}

/// Four shapes, each an object holding its variant.
fn shapes() -> [Shape; 4] {
    [
        Shape::Line(1),
        Shape::Rect {
            w: 2,
            h: 3,
        },
        Shape::Dot,
        Shape::Line(4),
    ]
}

#[test]
fn an_option_set_or_cleared_at_an_element_of_a_list_through_fetch_mut_replaces_that_element_alone() {
    let db = ArborDb::create_in_memory().unwrap();
    let table = db.open_table("t").unwrap();
    let w = table.write().unwrap();

    // A scalar, a derived struct and a derived enum: each takes the place of the element, whose fields go with it,
    // and `None` then takes its place in turn, at the first, a middle and the last element alike.
    let rect = Shape::Rect {
        w: 9,
        h: 9,
    };

    assert_options_replaced_in_place_through_a_cursor(&w, &[1_i64, 2, 3, 4], &20);
    assert_options_replaced_in_place_through_a_cursor(
        &w,
        &points(),
        &Point {
            x: 0,
            y: 0,
        },
    );
    assert_options_replaced_in_place_through_a_cursor(&w, &shapes(), &Shape::Dot);
    assert_options_replaced_in_place_through_a_cursor(&w, &shapes(), &rect);

    // What the transaction holds, a commit persists.
    let mut expected = options(&shapes());
    expected[1] = Some(Shape::Dot);
    w.store("v", &options(&shapes())).unwrap();
    {
        let list: SeqMut<'_, Option<Shape>> = w.fetch_mut("v").unwrap().unwrap();
        list.get(1).unwrap().unwrap().set(Some(&Shape::Dot)).unwrap();
    }
    w.commit().unwrap();

    let r = table.read().unwrap();
    assert_eq!(r.load::<Vec<Option<Shape>>>("v").unwrap(), Some(expected));
}

#[test]
fn an_option_set_or_cleared_at_an_element_of_a_list_through_a_writer_of_ones_own_replaces_that_element_alone() {
    // The writer is asked to put a `Null` leaf in place of the element, then to store the value over it,
    // so that no element moves.
    let rect = Shape::Rect {
        w: 9,
        h: 9,
    };

    assert_options_replaced_in_place_through_a_writer_of_ones_own(&[1_i64, 2, 3, 4], &20);
    assert_options_replaced_in_place_through_a_writer_of_ones_own(
        &points(),
        &Point {
            x: 0,
            y: 0,
        },
    );
    assert_options_replaced_in_place_through_a_writer_of_ones_own(&shapes(), &Shape::Dot);
    assert_options_replaced_in_place_through_a_writer_of_ones_own(&shapes(), &rect);
}

#[test]
fn a_document_set_at_an_element_of_a_list_replaces_that_element_alone() {
    let db = ArborDb::create_in_memory().unwrap();
    let table = db.open_table("t").unwrap();
    let w = table.write().unwrap();

    // One value takes the place of another: a scalar that of an object, a list that of the scalar,
    // then an object that of the list.
    let scalar = Value::Leaf(Scalar::I64(20));
    let list = Value::List(vec![scalar.clone(), Value::new_empty_list()]);
    let mut object = Value::new_empty_node();
    assert!(object.set_value("w", scalar.clone()));

    // A file of the transaction, then a value in memory, through a writer of the caller's own.
    w.store("v", &shapes().to_vec()).unwrap();
    let writer = Arc::new(Editing::default());
    shapes().to_vec().store(&*writer, &VPath::root()).unwrap();

    let documents: [DocumentMut<'_>; 2] = [
        w.fetch_mut("v").unwrap().unwrap(),
        AMut::open(Arc::clone(&writer) as Arc<dyn Writer>, VPath::root()),
    ];

    for document in documents {
        let mut expected = document.get().unwrap();

        for index in INDEXES {
            for value in [&scalar, &list, &object] {
                document.list().get(index).unwrap().unwrap().set(value).unwrap();

                assert!(expected.set_value(element(index), value.clone()));
                assert_eq!(document.get().unwrap(), expected, "{value:?} at [{index}]");
            }
        }
    }
}

#[test]
fn a_derived_enum_stored_at_an_element_of_a_list_replaces_it_whole_in_its_place() {
    let db = ArborDb::create_in_memory().unwrap();
    let table = db.open_table("t").unwrap();
    let w = table.write().unwrap();

    // Each variant takes the place of the element whole, without the field of the variant that was there:
    // fields where a scalar was, a scalar where fields were, a scalar where nothing was, nothing where a scalar was.
    let replacements = [
        (
            0,
            Shape::Rect {
                w: 5,
                h: 6,
            },
        ),
        (1, Shape::Line(7)),
        (2, Shape::Line(8)),
        (3, Shape::Dot),
    ];

    for (index, shape) in replacements {
        let mut expected = shapes().to_vec();
        expected[index] = shape.clone();

        // Through the cursor of `fetch_mut`, which an accessor of the caller's own stores through directly.
        w.store("v", &shapes().to_vec()).unwrap();
        w.store("expected", &expected).unwrap();
        {
            let raw: Raw<'_> = w.fetch_mut("v").unwrap().unwrap();
            shape.store(&raw.writer, &element(index)).unwrap();
        }

        assert_eq!(
            w.load_value("v").unwrap(),
            w.load_value("expected").unwrap(),
            "{shape:?} at [{index}] through a cursor"
        );

        // Through a writer of the caller's own.
        let (writer, reference) = (Editing::default(), Editing::default());
        shapes().to_vec().store(&writer, &VPath::root()).unwrap();
        expected.store(&reference, &VPath::root()).unwrap();
        shape.store(&writer, &element(index)).unwrap();

        assert_eq!(
            *writer.value.lock().unwrap(),
            *reference.value.lock().unwrap(),
            "{shape:?} at [{index}] through a writer of one's own"
        );
    }

    // A commit persists what the transaction holds: read back through the list, each element is the variant there.
    w.store("v", &shapes().to_vec()).unwrap();
    {
        let raw: Raw<'_> = w.fetch_mut("v").unwrap().unwrap();
        Shape::Dot.store(&raw.writer, &element(0)).unwrap();
    }
    w.commit().unwrap();

    let list: Seq<'static, Shape> = table.read().unwrap().fetch("v").unwrap().unwrap();
    let variants = (0..4)
        .map(|index| list.get(index).unwrap().unwrap().variant().unwrap())
        .collect::<Vec<_>>();

    assert_eq!(variants, ["Dot", "Rect", "Dot", "Line"]);
}

/// A list whose store writes its first element twice: a shape, then another shape over it.
struct Twice;

impl AData for Twice {
    type Mut<'t> = SeqMut<'t, Shape>;
    type Ref<'t> = Seq<'t, Shape>;

    fn store<W: Writer>(&self, writer: &W, at: &VPath) -> AdbResult<()> {
        shapes().to_vec().store(writer, at)?;

        Shape::Dot.store(writer, &at.child_index(0))
    }

    fn load<R: Reader>(_: &R, _: &VPath) -> AdbResult<Self> {
        Ok(Self)
    }
}

#[test]
fn a_derived_enum_stored_over_an_element_that_store_wrote_already_is_refused_and_writes_nothing() {
    let db = ArborDb::create_in_memory().unwrap();
    let table = db.open_table("t").unwrap();
    let w = table.write().unwrap();
    w.store("v", &1_i64).unwrap();

    // The builder of `store` refuses a second write at a vnode: the `Null` leaf that would clear the element is one,
    // where removing it would have shifted the list and merged the variant into the next element.
    let error = w.store("v", &Twice).unwrap_err();

    assert_eq!(
        error.to_string(),
        "unexpected vnode at '[0]': expected leaf, found object"
    );
    assert_eq!(w.load::<i64>("v").unwrap(), Some(1));
}
