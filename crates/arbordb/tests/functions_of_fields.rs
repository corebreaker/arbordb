//! A function that stores a field in place of its type (`store_with`, `with`), and a flattened type written by hand,
//! may go anywhere in the container that holds the field: each finds there what it would in the value
//! that the `store` of the container builds, and the bytes stored in the end are those of that value.
//!
//! The container is not built, though (`written_bytes.rs`): only what these functions write is,
//! unless one of them asks for a part stored before its own.
//!
//! Each function is given the path of its field from the container: nothing of what holds the container is there.

#![cfg(feature = "derive")]

use std::{assert_matches, cell::RefCell, fmt::Debug};

use arbordb::{
    access::{MemTree, Reader, Writer},
    data::{encodes_as_stored, AFlatten, Map, MapMut, Scalar},
    export::JsonExporter,
    path::VPath,
    txn::WriteTxn,
    AData,
    AdbError,
    AdbResult,
    ArborDb,
    Value,
};

thread_local! {
    /// The path that each function was given, then what each of its accesses was answered, in order.
    static ANSWERS: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
}

/// A place where a function makes an access, from the path of its field.
#[derive(Clone, Copy, Debug)]
enum Place {
    /// That of its field.
    Own,
    /// A name below it.
    Below(&'static str),
    /// An index below it.
    Element(u64),
    /// Two steps below it.
    Deep(&'static str, u64),
    /// A name of the container.
    Beside(&'static str),
    /// An index of the container.
    Next(u64),
    /// Below a name of the container.
    BelowBeside(&'static str, &'static str),
    /// Below an index of the container.
    BelowNext(u64, u64),
    /// The container itself.
    Container,
}

impl Place {
    /// The path of the place, where `at` is that of the field.
    fn from(self, at: &VPath) -> VPath {
        let container = at.child_name("..");

        match self {
            Self::Own => at.clone(),
            Self::Below(name) => at.child_name(name),
            Self::Element(index) => at.child_index(index),
            Self::Deep(name, index) => at.child_name(name).child_index(index),
            Self::Beside(name) => container.child_name(name),
            Self::Next(index) => container.child_index(index),
            Self::BelowBeside(name, below) => container.child_name(name).child_name(below),
            Self::BelowNext(index, below) => container.child_index(index).child_index(below),
            Self::Container => container,
        }
    }
}

/// An access that a function makes.
#[derive(Clone, Copy, Debug)]
enum Op {
    /// `scalar_at`.
    Scalar(Place),
    /// `kind_at`.
    Kind(Place),
    /// `len_at`.
    Len(Place),
    /// `keys_at`.
    Keys(Place),
    /// `exists_at`.
    Exists(Place),
    /// `leaf_at`.
    Leaf(Place),
    /// `value_at`.
    Whole(Place),
    /// `put_scalar`, of a number.
    Put(Place, i64),
    /// `ensure_container`, of a list or of an object.
    Ensure(Place, bool),
    /// `remove`.
    Remove(Place),
    /// None: the function fails.
    Fail,
}

impl Op {
    /// Makes the access, and returns what it is answered.
    fn make<W: Writer>(self, writer: &W, at: &VPath) -> AdbResult<String> {
        /// The text of what was found.
        fn told(found: impl Debug) -> String {
            format!("{found:?}")
        }

        match self {
            Self::Scalar(place) => writer.scalar_at(&place.from(at)).map(told),
            Self::Kind(place) => writer.kind_at(&place.from(at)).map(told),
            Self::Len(place) => writer.len_at(&place.from(at)).map(told),
            Self::Keys(place) => writer.keys_at(&place.from(at)).map(told),
            Self::Exists(place) => writer.exists_at(&place.from(at)).map(told),
            Self::Leaf(place) => writer.leaf_at(&place.from(at)).map(told),
            Self::Whole(place) => writer.value_at(&place.from(at)).map(told),
            Self::Put(place, n) => writer.put_scalar(&place.from(at), Scalar::I64(n)).map(told),
            Self::Ensure(place, list) => writer.ensure_container(&place.from(at), list).map(told),
            Self::Remove(place) => writer.remove(&place.from(at)).map(told),
            Self::Fail => Err(AdbError::CannotAccess(String::from("the function fails"))),
        }
    }
}

/// What a function does: each access that it makes, and whether it stops there if that one fails.
#[derive(Clone, Debug, Default)]
struct Script(Vec<(Op, bool)>);

impl Script {
    /// The script of a function that goes on whatever it is answered.
    fn of(ops: &[Op]) -> Self {
        Self(ops.iter().map(|op| (*op, false)).collect())
    }

    /// Whether the function does nothing: the predicate of `skip_store_if`.
    fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

/// The function of each field: it runs `script`, and keeps what it is answered.
fn run<W: Writer>(script: &Script, writer: &W, at: &VPath) -> AdbResult<()> {
    // What is kept tells each path from the container, wherever that one stands in what is built.
    let container = at.child_name("..").to_string();
    let keep = |answer: String| {
        let answer = match container.as_str() {
            "" => answer,
            container => answer.replace(&format!("{container}/"), "").replace(container, ""),
        };

        ANSWERS.with_borrow_mut(|answers| answers.push(answer));
    };
    keep(at.to_string());

    script.0.iter().try_for_each(|(op, stops)| {
        let answer = op.make(writer, at);
        keep(answer.as_ref().map_or_else(AdbError::to_string, String::clone));

        if *stops { answer.map(drop) } else { Ok(()) }
    })
}

impl AData for Script {
    type Mut<'t> = MapMut<'t, i64>;
    type Ref<'t> = Map<'t, i64>;

    fn store<W: Writer>(&self, writer: &W, at: &VPath) -> AdbResult<()> {
        run(self, writer, at)
    }

    fn load<R: Reader>(_: &R, _: &VPath) -> AdbResult<Self> {
        Ok(Self::default())
    }
}

/// A type written by hand for the others to flatten: it stores a field, then runs its script for another one.
#[derive(Clone, Debug, Default)]
struct ByHand(Script);

impl AData for ByHand {
    type Mut<'t> = MapMut<'t, i64>;
    type Ref<'t> = Map<'t, i64>;

    fn store<W: Writer>(&self, writer: &W, at: &VPath) -> AdbResult<()> {
        writer.ensure_container(at, false)?;
        writer.put_scalar(&at.child_name("hand"), Scalar::I64(1))?;

        run(&self.0, writer, &at.child_name("own"))
    }

    fn load<R: Reader>(_: &R, _: &VPath) -> AdbResult<Self> {
        Ok(Self::default())
    }
}

impl AFlatten for ByHand {}

/// What `store` comes to: each answer that the functions were given, then the value, or the error.
fn outcome(store: impl FnOnce() -> AdbResult<Value>) -> (Vec<String>, Result<Value, String>) {
    ANSWERS.take();
    let stored = store().map_err(|error| error.to_string());

    (ANSWERS.take(), stored)
}

/// What the store of `value` through `w` comes to ([`outcome`]).
fn stored<T: AData>(w: &WriteTxn, value: &T) -> (Vec<String>, Result<Value, String>) {
    outcome(|| {
        w.store("v", value)?;

        Ok(w.load_value("v")?.expect("the value is stored"))
    })
}

/// Asserts that `w` stores `value` as its `store` builds it, each function answered alike on the way,
/// and returns the outcome of both.
#[track_caller]
fn assert_stored_as_built<T: AData + Debug>(w: &WriteTxn, value: &T) -> (Vec<String>, Result<Value, String>) {
    let stored = assert_built_within(w, 128, value);
    assert!(stored.1.is_err() || encodes_as_stored(value).unwrap(), "{value:#?}");

    stored
}

/// The same, where the database of `w` takes a value `max_depth` steps deep, and no deeper.
#[track_caller]
fn assert_built_within<T: AData + Debug>(
    w: &WriteTxn,
    max_depth: u32,
    value: &T,
) -> (Vec<String>, Result<Value, String>) {
    let stored = stored(w, value);
    let built = outcome(|| {
        let tree = MemTree::new().with_max_depth(max_depth);
        value.store(&tree, &VPath::root())?;

        Ok(tree.into_value())
    });
    assert_eq!(stored, built, "at most {max_depth} steps: {value:#?}");

    stored
}

/// Asserts that the last answer that the function of `value` is given is `answer`,
/// and that the value is then stored as the one whose JSON is `stored`, or refused by that error.
#[track_caller]
fn assert_answered_and_stored<T: AData + Debug>(value: &T, answer: &str, stored: &str) {
    let table = ArborDb::create_in_memory().unwrap().open_table("t").unwrap();
    let (answers, value_stored) = assert_stored_as_built(&table.write().unwrap(), value);

    assert_eq!(answers.last().unwrap(), answer, "{value:?}");
    assert_eq!(
        value_stored.map_or_else(|error| error, |value| value.export_to_json("", None).unwrap()),
        stored,
        "{value:?}"
    );
}

/// The message of the error of a second write at `at`.
fn twice(at: &str) -> String {
    format!("vnode '{at}' is written twice: a value stores one vnode at each path")
}

/// The message of the error of a write at the index `index` of a list of `len` elements.
fn past(index: u64, len: u64) -> String {
    format!("list index out of range at '[{index}]': {index} (length {len})")
}

/// A struct stored as an object, where a function stores the field between two others.
#[derive(AData, Debug)]
struct Object {
    before: i64,
    #[arbor(store_with = "run", skip_load)]
    own:    Script,
    after:  i64,
}

#[test]
fn a_function_goes_anywhere_in_the_object_that_holds_its_field() {
    use self::{Op::*, Place::*};

    let (before, after, new) = (Beside("before"), Beside("after"), Beside("new"));
    let untouched = r#"{"after":3,"before":1}"#;

    let assert = |ops: &[Op], answer: &str, stored: &str| {
        let object = Object {
            before: 1,
            own:    Script::of(ops),
            after:  3,
        };

        assert_answered_and_stored(&object, answer, stored);
    };

    // It writes its field, or nothing.
    assert(&[Put(Own, 7)], "()", r#"{"after":3,"before":1,"own":7}"#);
    assert(
        &[Ensure(Own, true), Put(Element(0), 7)],
        "()",
        r#"{"after":3,"before":1,"own":[7]}"#,
    );
    assert(&[], "own", untouched);

    // It reads what is stored before its field, and finds nothing of what comes after it.
    assert(&[Leaf(before)], "I64(1)", untouched);
    assert(&[Keys(Container)], r#"["before"]"#, untouched);
    assert(&[Leaf(after)], "path not found: after", untouched);

    // It writes another field, which no other write may do.
    assert(&[Put(new, 7)], "()", r#"{"after":3,"before":1,"new":7}"#);
    assert(&[Put(before, 7)], &twice("before"), untouched);
    assert(&[Put(after, 7)], "()", &twice("after"));

    // It removes one, and may then write another in its place.
    assert(&[Remove(before)], "true", r#"{"after":3}"#);
    assert(&[Remove(before), Put(before, 7)], "()", r#"{"after":3,"before":7}"#);
    assert(&[Put(Own, 7), Remove(Own)], "true", untouched);

    // It writes the object itself.
    assert(&[Ensure(Container, false)], "()", untouched);
    assert(
        &[Ensure(Container, true)],
        "unexpected vnode at '': expected list, found object",
        untouched,
    );
    assert(&[Remove(Container), Ensure(Container, false)], "()", r#"{"after":3}"#);
    assert(
        &[Remove(Container), Put(Container, 7)],
        "()",
        "unexpected vnode at '': expected object, found leaf",
    );
}

/// A struct stored as a list, where a function stores the element between two others.
#[derive(AData, Debug)]
#[arbor(positional)]
struct List {
    before: i64,
    #[arbor(store_with = "run", skip_load)]
    own:    Script,
    after:  i64,
}

#[test]
fn a_function_goes_anywhere_in_the_list_that_holds_its_element() {
    use self::{Op::*, Place::*};

    let assert = |ops: &[Op], answer: &str, stored: &str| {
        let list = List {
            before: 1,
            own:    Script::of(ops),
            after:  3,
        };

        assert_answered_and_stored(&list, answer, stored);
    };

    // It writes its element: the next one has no place otherwise.
    assert(&[Put(Own, 7)], "()", "[1,7,3]");
    assert(&[Ensure(Own, false), Put(Below("x"), 7)], "()", r#"[1,{"x":7},3]"#);
    assert(&[], "[1]", &past(2, 1));

    // It reads what is stored before its element, and finds nothing of what comes after it.
    assert(&[Put(Own, 7), Leaf(Next(0))], "I64(1)", "[1,7,3]");
    assert(&[Put(Own, 7), Len(Container)], "2", "[1,7,3]");
    assert(&[Put(Own, 7), Exists(Next(2))], "false", "[1,7,3]");

    // It writes another element, which no other write may do.
    assert(&[Put(Next(0), 7)], &twice("[0]"), &past(2, 1));
    assert(&[Put(Own, 7), Put(Next(2), 8)], "()", &twice("[2]"));
    assert(&[Put(Next(2), 7)], &past(2, 1), &past(2, 1));

    // It removes one, and those after it each take the place before.
    assert(&[Put(Own, 7), Remove(Next(0))], "true", &past(2, 1));
    assert(&[Put(Own, 7), Put(Next(2), 8), Remove(Next(0))], "true", "[7,8,3]");

    // It writes the list itself.
    assert(&[Put(Own, 7), Ensure(Container, true)], "()", "[1,7,3]");
    assert(&[Remove(Container), Ensure(Container, true)], "()", &past(2, 0));
}

/// A struct whose last field is of a type that runs a script as well, after the one that a function stores.
#[derive(AData, Debug)]
struct Followed {
    before: i64,
    #[arbor(store_with = "run", skip_load)]
    own:    Script,
    after:  Script,
}

#[test]
fn nothing_runs_once_a_function_failed() {
    use self::{Op::*, Place::*};

    // Whether or not it had the field before its own built first.
    for ops in [&[Fail][..], &[Kind(Beside("before")), Fail]] {
        let failed = Followed {
            before: 1,
            own:    Script(ops.iter().map(|op| (*op, true)).collect()),
            after:  Script::of(&[Put(Own, 3)]),
        };

        let error = "impossible access: the function fails";
        assert_answered_and_stored(&failed, error, error);
    }
}

/// A struct whose first field is of a type that runs a script as well, before the one that a function stores.
#[derive(AData)]
struct Preceded {
    before: Script,
    #[arbor(store_with = "run", skip_load)]
    own:    Script,
}

#[test]
fn a_field_that_cannot_be_stored_refuses_its_container_by_its_own_error_whichever_function_finds_it_out() {
    use self::{Op::*, Place::*};

    let table = ArborDb::create_in_memory().unwrap().open_table("t").unwrap();
    let w = table.write().unwrap();

    // The function passes the error that it is told on, or goes on.
    for stops in [true, false] {
        let (answers, stored) = stored(
            &w,
            &Preceded {
                before: Script(vec![(Ensure(Own, true), true), (Put(Element(1), 7), true)]),
                own:    Script(vec![(Exists(Beside("before")), stops)]),
            },
        );

        assert_eq!(
            answers.last().unwrap(),
            "impossible access: a field before this one could not be stored"
        );
        assert_eq!(
            stored.unwrap_err(),
            "list index out of range at 'before[1]': 1 (length 0)"
        );
    }
}

/// A struct a function of which copies what another field holds at its end.
#[derive(AData, Debug)]
struct Copied {
    chain: Value,
    #[arbor(store_with = "copy_the_end", skip_load)]
    lists: u64,
}

/// Stores what the field `chain` holds at its end, below `lists` lists, each of which holds the next one.
fn copy_the_end<W: Writer>(lists: &u64, writer: &W, at: &VPath) -> AdbResult<()> {
    let chain = at.child_name("..").child_name("chain");
    let end = (0..*lists).fold(chain, |end, _| end.child_index(0));

    writer.put_scalar(at, writer.leaf_at(&end)?)
}

#[test]
fn a_function_goes_as_deep_as_it_will_in_a_part_stored_before_its_own() {
    let table = ArborDb::create_in_memory().unwrap().open_table("t").unwrap();
    let w = table.write().unwrap();

    for lists in 0..20 {
        let copied = Copied {
            chain: (0..lists).fold(Value::Leaf(Scalar::I64(7)), |held, _| Value::List(vec![held])),
            lists,
        };
        let (_, stored) = assert_stored_as_built(&w, &copied);

        assert_eq!(
            stored.unwrap().export_to_json("lists", None).unwrap(),
            "7",
            "{lists} lists"
        );
    }
}

/// A struct a function of which goes down as many steps as it is told that it may, then so many more.
#[derive(AData)]
struct Deep {
    before: i64,
    #[arbor(store_with = "as_deep_as_told", skip_load)]
    beyond: usize,
}

/// Stores lists that hold one another, down to the limit that `writer` tells, then `beyond` steps past it.
fn as_deep_as_told<W: Writer>(beyond: &usize, writer: &W, at: &VPath) -> AdbResult<()> {
    let mut end = at.clone();
    while end.len() < writer.max_depth() as usize + beyond {
        writer.ensure_container(&end, true)?;
        end = end.child_index(0);
    }

    writer.put_scalar(&end, Scalar::Null)
}

/// How many steps below the root of `value` its deepest vnode stands.
fn steps_of(value: &Value) -> u32 {
    let below = match value {
        Value::Leaf(_) => None,
        Value::List(items) => items.iter().map(steps_of).max(),
        Value::Node(fields) => fields.values().map(steps_of).max(),
    };

    below.map_or(0, |steps| steps + 1)
}

#[test]
fn a_function_is_told_how_deep_it_may_go_wherever_its_container_stands() {
    const MAX: u32 = 12;

    /// Asserts that the value which `held` makes of a [`Deep`] is stored down to the limit, and no further.
    fn assert<T: AData>(w: &WriteTxn, held: impl Fn(Deep) -> T) {
        let store = |beyond| {
            w.store(
                "v",
                &held(Deep {
                    before: 1,
                    beyond,
                }),
            )
        };

        store(0).unwrap();
        assert_eq!(steps_of(&w.load_value("v").unwrap().unwrap()), MAX);

        assert_matches!(
            store(1),
            Err(AdbError::TooDeep {
                max_depth: MAX,
            })
        );
    }

    let db = ArborDb::builder().max_depth(MAX).create_in_memory().unwrap();
    let w = db.open_table("t").unwrap().write().unwrap();

    assert(&w, |deep| deep);
    assert(&w, |deep| [deep]);
    assert(&w, |deep| [[[deep]]]);
}

#[derive(AData, Clone, Copy, Debug)]
struct Point {
    x: i64,
    y: i64,
}

/// A point to store.
const POINT: Point = Point {
    x: 1,
    y: 2,
};

/// Whether `n` is zero: the predicate of `skip_store_if`.
fn is_zero(n: &i64) -> bool {
    *n == 0
}

/// A struct whose functions store two fields, one of which it may leave out, as it may another field.
#[derive(AData, Debug)]
struct Two {
    #[arbor(store_with = "run", skip_load)]
    first:  Script,
    a:      Vec<Point>,
    #[arbor(skip_store_if = "is_zero", default)]
    x:      i64,
    #[arbor(store_with = "run", skip_store_if = "Script::is_empty", skip_load)]
    second: Script,
    b:      i64,
}

/// A struct for the others to flatten, a function of which stores a field.
#[derive(AData, Debug)]
struct Inner {
    x:   i64,
    #[arbor(store_with = "run", skip_load)]
    own: Script,
    y:   Vec<i64>,
}

/// A struct that flattens two others, one of them written by hand, between two fields.
#[derive(AData, Debug)]
struct Flattening {
    b:     i64,
    #[arbor(flatten)]
    inner: Inner,
    #[arbor(flatten)]
    hand:  ByHand,
    a:     Vec<i64>,
}

/// A struct stored as a list, whose functions store two elements, and which may leave out its last one.
#[derive(AData, Debug)]
#[arbor(positional)]
struct Listed {
    a:      i64,
    z:      Vec<i64>,
    #[arbor(store_with = "run", skip_load)]
    first:  Script,
    b:      Point,
    #[arbor(store_with = "run", skip_load)]
    second: Script,
    #[arbor(skip_store_if = "is_zero", default)]
    c:      i64,
}

/// What a function stores a part of.
#[derive(Clone, Copy, PartialEq)]
enum Held {
    /// A container that stands at the root of the value.
    Root,
    /// The payload of a variant, which the value holds.
    Payload,
}

/// Draws the script of each function, a splitmix64: the same ones each time.
struct Draw(u64);

impl Draw {
    /// A number below `bound`.
    fn below(&mut self, bound: usize) -> usize {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);

        let mut drawn = self.0;
        drawn = (drawn ^ (drawn >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        drawn = (drawn ^ (drawn >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);

        ((drawn ^ (drawn >> 31)) % bound as u64) as usize
    }

    /// An index among the first `bound` ones.
    fn index(&mut self, bound: usize) -> u64 {
        self.below(bound) as u64
    }

    /// The name of a part of some of the containers, or of none.
    fn name(&mut self) -> &'static str {
        const NAMES: [&str; 11] = ["a", "b", "x", "y", "z", "first", "second", "tag", "0", "1", "new"];

        NAMES[self.below(NAMES.len())]
    }

    fn place(&mut self) -> Place {
        match self.below(18) {
            0..7 => Place::Own,
            7 => Place::Below(self.name()),
            8 | 9 => Place::Element(self.index(3)),
            10 => Place::Deep(self.name(), self.index(2)),
            11 | 12 => Place::Beside(self.name()),
            13 | 14 => Place::Next(self.index(6)),
            15 => Place::BelowBeside(self.name(), self.name()),
            16 => Place::BelowNext(self.index(6), self.index(2)),
            _ => Place::Container,
        }
    }

    fn op(&mut self, held: Held) -> Op {
        let place = self.place();

        match self.below(20) {
            0 => Op::Scalar(place),
            1 => Op::Kind(place),
            2 => Op::Len(place),
            3 => Op::Keys(place),
            4 => Op::Exists(place),
            5 => Op::Leaf(place),
            6 | 7 => Op::Whole(place),
            8..13 => Op::Put(place, self.index(100) as i64),
            13..16 => Op::Ensure(place, self.below(2) == 0),
            // Once it is removed, the payload of a variant leaves nothing where it stood,
            // and the root of a value a `Null` leaf.
            16..19 if held == Held::Payload && matches!(place, Place::Container) => Op::Kind(place),
            16..19 => Op::Remove(place),
            _ => Op::Fail,
        }
    }

    /// The script of a function that stores a part of `held`.
    fn script(&mut self, held: Held) -> Script {
        let len = self.below(5);

        Script((0..len).map(|_| (self.op(held), self.below(6) == 0)).collect())
    }

    /// The same, for an element of a list: most of them write it, for those after it to have a place.
    fn element(&mut self, held: Held) -> Script {
        let mut script = self.script(held);

        if let Some(write) = [
            Op::Put(Place::Own, 7),
            Op::Ensure(Place::Own, true),
            Op::Ensure(Place::Own, false),
        ]
        .get(self.below(4))
        {
            script.0.insert(0, (*write, false));
        }

        script
    }

    fn inner(&mut self, held: Held) -> Inner {
        Inner {
            x:   1,
            own: self.script(held),
            y:   vec![4, 5],
        }
    }
}

/// Declares an enum for each tagging, with a variant of each shape that holds a field which a function stores,
/// and the draw of one of them: `payload` tells where the tagging puts the fields of a variant.
macro_rules! enums {
    ($($(#[$attribute:meta])? $name:ident: $payload:expr;)+) => {$(
        #[derive(AData, Debug)]
        $(#[$attribute])?
        enum $name {
            Named {
                a:   i64,
                z:   Vec<i64>,
                #[arbor(store_with = "run", skip_load)]
                own: Script,
                b:   Point,
            },
            Flattened {
                b:      i64,
                #[arbor(flatten)]
                inner:  Inner,
                #[arbor(flatten)]
                hand:   ByHand,
                #[arbor(store_with = "run", skip_load)]
                second: Script,
                a:      Vec<i64>,
            },
            Tuple(
                i64,
                #[arbor(store_with = "run", skip_load)] Script,
                Vec<i64>,
                #[arbor(store_with = "run", skip_load)] Script,
                Point,
            ),
            Newtype(#[arbor(store_with = "run", skip_load)] Script),
        }

        impl $name {
            /// A variant drawn at random.
            fn drawn(draw: &mut Draw) -> Self {
                match draw.below(4) {
                    0 => Self::Named {
                        a:   1,
                        z:   vec![1],
                        own: draw.script($payload),
                        b:   POINT,
                    },
                    1 => Self::Flattened {
                        b:      1,
                        inner:  draw.inner($payload),
                        hand:   ByHand(draw.script($payload)),
                        second: draw.script($payload),
                        a:      vec![2],
                    },
                    2 => Self::Tuple(1, draw.element($payload), vec![1], draw.element($payload), POINT),
                    _ => Self::Newtype(draw.script(Held::Root)),
                }
            }
        }
    )+};
}

enums! {
    External: Held::Payload;
    #[arbor(tag = "tag")] Internal: Held::Root;
    #[arbor(tag = "At", content = "Content")] Adjacent: Held::Payload;
    #[arbor(tag = "Tag", content = "Content")] AdjacentTagLast: Held::Payload;
    #[arbor(untagged)] Untagged: Held::Root;
}

#[test]
fn a_function_is_answered_as_by_the_value_that_the_store_of_its_container_builds() {
    const ROUNDS: usize = 1_000;

    let table = ArborDb::create_in_memory().unwrap().open_table("t").unwrap();
    let w = table.write().unwrap();
    let mut draw = Draw(192);
    let mut stored = [0; 8];

    for _ in 0..ROUNDS {
        let root = Held::Root;

        let outcomes = [
            assert_stored_as_built(
                &w,
                &Two {
                    first:  draw.script(root),
                    a:      vec![POINT],
                    x:      draw.index(2) as i64,
                    second: draw.script(root),
                    b:      1,
                },
            ),
            assert_stored_as_built(
                &w,
                &Flattening {
                    b:     1,
                    inner: draw.inner(root),
                    hand:  ByHand(draw.script(root)),
                    a:     vec![1],
                },
            ),
            assert_stored_as_built(
                &w,
                &Listed {
                    a:      1,
                    z:      vec![1, 2],
                    first:  draw.element(root),
                    b:      POINT,
                    second: draw.element(root),
                    c:      draw.index(2) as i64,
                },
            ),
            assert_stored_as_built(&w, &External::drawn(&mut draw)),
            assert_stored_as_built(&w, &Internal::drawn(&mut draw)),
            assert_stored_as_built(&w, &Adjacent::drawn(&mut draw)),
            assert_stored_as_built(&w, &AdjacentTagLast::drawn(&mut draw)),
            assert_stored_as_built(&w, &Untagged::drawn(&mut draw)),
        ];

        for (count, (_, outcome)) in stored.iter_mut().zip(outcomes) {
            *count += usize::from(outcome.is_ok());
        }
    }

    // Many of them are stored, rather than refused, whatever holds the fields.
    assert!(stored.iter().all(|stored| *stored > ROUNDS / 3), "{stored:?}");
}

/// A struct that holds what a function stores, and nothing else.
#[derive(AData, Debug)]
struct Alone {
    #[arbor(store_with = "run", skip_load)]
    own: Script,
}

/// The same, stored as a list.
#[derive(AData, Debug)]
#[arbor(positional)]
struct AloneInList {
    #[arbor(store_with = "run", skip_load)]
    own: Script,
}

/// What holds a value one step below itself.
#[derive(AData, Debug)]
struct Holder<T> {
    holder: T,
}

#[test]
fn a_function_is_told_what_has_no_room_as_by_that_value_and_never_runs_in_a_container_that_has_none() {
    let mut draw = Draw(192);

    let object = |own| Alone {
        own,
    };
    let list = |own| AloneInList {
        own,
    };

    for max in 0..5 {
        let db = ArborDb::builder().max_depth(max).create_in_memory().unwrap();
        let w = db.open_table("t").unwrap().write().unwrap();
        let mut stored = [0; 4];

        for _ in 0..300 {
            let (root, below) = (Held::Root, Held::Payload);

            let outcomes = [
                assert_built_within(&w, max, &object(draw.script(root))),
                assert_built_within(&w, max, &list(draw.element(root))),
                assert_built_within(
                    &w,
                    max,
                    &Holder {
                        holder: object(draw.script(below)),
                    },
                ),
                assert_built_within(
                    &w,
                    max,
                    &Holder {
                        holder: Holder {
                            holder: list(draw.element(below)),
                        },
                    },
                ),
            ];

            for (count, (_, outcome)) in stored.iter_mut().zip(outcomes) {
                *count += usize::from(outcome.is_ok());
            }
        }

        // No value is stored whose container has no room, and some are of any other.
        for (stored, steps) in stored.into_iter().zip([0, 0, 1, 2]) {
            assert_eq!(
                stored > 0,
                steps <= max,
                "a container {steps} steps down, where a value takes {max}"
            );
        }
    }
}
