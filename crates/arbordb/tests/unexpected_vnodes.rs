//! A read of a sound value that finds a vnode of another kind than the one that it needs tells of that vnode,
//! rather than that the value is damaged, or that nothing stands there.
//!
//! An application meets such a value once its types changed: the bytes are sound, and hold a value of another type.
//! The read fails then with [`UnexpectedNode`](AdbError::UnexpectedNode),
//! which names the kind that it needs, the one that it finds, and the path of that vnode:
//! the one that is read, or one on the way there, as the leaf in place of a struct, which holds none of its fields.
//! A type that tells how many elements its list holds, as a tuple or a positional struct does, needs it to end there:
//! in a longer one, it finds the first element that it does not know.
//! Each other error keeps to what it tells:
//!
//! - [`PathNotFound`](AdbError::PathNotFound): nothing stands there, though a vnode could, as at a missing field;
//! - [`TypeMismatch`](AdbError::TypeMismatch): a leaf stands there, which holds a scalar of another type;
//! - [`VariantNotFound`](AdbError::VariantNotFound): no variant of an enum takes the value;
//! - [`Corrupt`](AdbError::Corrupt): the bytes of the value cannot be decoded (`corrupted_entries.rs`).
//!
//! A type whose parts may all be missing needs a vnode of its own kind, as any other does:
//! none of them would tell of another one, so it looks at its vnode itself (`missing_parts.rs`).
//! Where nothing stands, it loads all the same, each of them by default.
//!
//! Each read stands here against each kind of vnode, then against none, at the root of a value and in a field of it.

#![cfg(feature = "derive")]

use std::{
    any::type_name,
    assert_matches,
    collections::BTreeMap,
    fmt::Debug,
    ops::{Bound, Range, RangeFrom, RangeInclusive, RangeTo},
    sync::Arc,
};

use arbordb::{
    access::{Reader, Writer},
    data::{AIdentifiable, AMut, AValue, Bytes, Leaf, LeafMut, Map, MapMut, Opt, Scalar},
    path::VPath,
    AData,
    AdbError,
    AdbResult,
    ArborDb,
    Table,
    Value,
};

/// What a read answers of a vnode.
#[derive(Clone, Copy)]
enum Answer {
    /// It reads it.
    Reads,
    /// It needs one of this kind in its place.
    Needs(&'static str),
    /// It needs one at this path below it, where nothing stands: at its own path, for an empty one.
    Lacks(&'static str),
    /// It needs a scalar of this type in place of the integer that it holds.
    Mismatch(&'static str),
    /// It needs a variant that takes it, by this tag if it holds one.
    NoVariant(Option<&'static str>),
    /// It needs a list that ends before the leaf that this one holds first.
    Ends,
}

use Answer::{Ends, Lacks, Mismatch, Needs, NoVariant, Reads};

impl Answer {
    /// The message of the error with which the read fails, or `None` if it does not,
    /// for a vnode of the kind `found`, at `at`.
    fn refusal(self, at: &str, found: &str) -> Option<String> {
        let message = match self {
            Reads => return None,
            Needs(expected) => format!("unexpected vnode at '{at}': expected {expected}, found {found}"),
            Lacks(below) => format!("path not found: {}", format!("{at}{below}").trim_start_matches('/')),
            Mismatch(expected) => format!("type mismatch: expected {expected}, found i64"),
            NoVariant(None) => format!("no variant takes the value at '{at}'"),
            NoVariant(Some(tag)) => format!("no variant takes the value at '{at}', tagged '{tag}'"),
            Ends => format!("unexpected vnode at '{at}[0]': expected the end of the list, found leaf"),
        };

        Some(message)
    }
}

/// What a read answers of a leaf, of a list and of an object, then of nothing: those of [`vnodes`].
type Answers = [Answer; 4];

/// What a read that needs a leaf answers.
const LEAF: Answers = [Reads, Needs("leaf"), Needs("leaf"), Lacks("")];

/// What a read that takes a vnode of any kind answers.
const ANY: Answers = [Reads, Reads, Reads, Lacks("")];

/// What a read that needs a list answers.
const LIST: Answers = [Needs("list"), Reads, Needs("list"), Lacks("")];

/// What a read that needs a list of two elements answers: that of [`vnodes`] lacks the second one.
const PAIR: Answers = [Needs("list"), Lacks("[1]"), Needs("list"), Lacks("")];

/// What a read that needs a list which holds none answers.
const NONE: Answers = [Needs("list"), Ends, Needs("list"), Lacks("")];

/// What a read that needs an object answers.
const OBJECT: Answers = [Needs("object"), Needs("object"), Reads, Lacks("")];

fn int(value: i64) -> Value {
    Value::Leaf(Scalar::I64(value))
}

fn text(value: &str) -> Value {
    Value::Leaf(Scalar::Str(String::from(value)))
}

fn list<const N: usize>(elements: [Value; N]) -> Value {
    Value::List(Vec::from(elements))
}

/// An object of `fields`, but for those that hold nothing.
fn object<const N: usize>(fields: [(&str, Option<Value>); N]) -> Value {
    let fields = fields.into_iter();

    Value::Node(
        fields
            .filter_map(|(name, value)| Some((String::from(name), value?)))
            .collect(),
    )
}

/// What a read finds, by the name of its kind: a leaf, a list, an object, then nothing.
fn vnodes() -> [(&'static str, Option<Value>); 4] {
    [
        ("leaf", Some(int(5))),
        ("list", Some(list([int(1)]))),
        ("object", Some(object([("x", Some(int(1)))]))),
        ("nothing", None),
    ]
}

/// A table whose file `v` holds `value`.
fn table_of(value: &Value) -> Table {
    let table = ArborDb::create_in_memory().unwrap().open_table("t").unwrap();
    let w = table.write().unwrap();

    w.store_value("v", value).unwrap();
    w.commit().unwrap();

    table
}

/// The message of the error of `answer`, if it is one.
fn refusal<T>(answer: AdbResult<T>) -> Option<String> {
    answer.err().map(|error| error.to_string())
}

/// Asserts that `read`, on the value that `around` puts around each of [`vnodes`], at `at`, answers as `answers` tell.
/// It puts none around nothing where a value cannot lack its vnode.
#[track_caller]
fn assert_answers(
    what: &str,
    at: &str,
    answers: Answers,
    around: impl Fn(Option<Value>) -> Option<Value>,
    read: impl Fn(&Table) -> Option<String>,
) {
    for ((kind, vnode), answer) in vnodes().into_iter().zip(answers) {
        let Some(value) = around(vnode) else {
            continue;
        };

        assert_eq!(
            read(&table_of(&value)),
            answer.refusal(at, kind),
            "{what}: {kind} at '{at}'"
        );
    }
}

/// A value that holds `vnode` in its field `at`.
fn held(vnode: Option<Value>) -> Option<Value> {
    Some(object([("at", vnode)]))
}

/// A `T` in the field `at` of a value.
#[derive(AData, Debug)]
struct Held<T> {
    at: T,
}

/// An accessor of the caller's own, which keeps the writer that `fetch_mut` opens it on, to read through it directly.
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

/// The error with which the file `v` fails to load as a `T`, if it does:
/// the same one from a snapshot, from a write, and through a mutable accessor.
#[track_caller]
fn load<T: AData>(table: &Table) -> Option<String> {
    let refused = refusal(table.read().unwrap().load::<T>("v"));

    let w = table.write().unwrap();
    let raw: Raw<'_> = w.fetch_mut("v").unwrap().unwrap();
    assert_eq!(refusal(w.load::<T>("v")), refused, "in a write");
    assert_eq!(
        refusal(T::load(&raw.writer, &raw.base)),
        refused,
        "through a mutable accessor"
    );

    refused
}

/// Asserts that `read`, which reads the field of a [`Held`], tells of the leaf or of the list that stands in place
/// of the struct, rather than of the field that it lacks, whether the field may be missing or not.
#[track_caller]
fn assert_needs_the_struct(what: &str, read: impl Fn(&Table) -> Option<String>) {
    let [leaf, list, ..] = vnodes();

    for (kind, vnode) in [leaf, list] {
        assert_eq!(
            read(&table_of(&vnode.unwrap())),
            Needs("object").refusal("", kind),
            "{what}: a field of a {kind}"
        );
    }
}

/// Asserts that a `load` of a `T` answers as `answers` tell, at the root of a value and in a field of it.
#[track_caller]
fn assert_loads<T: AData>(answers: Answers) {
    let what = type_name::<T>();

    assert_answers(what, "", answers, |vnode| vnode, load::<T>);
    assert_answers(what, "at", answers, held, load::<Held<T>>);
    assert_needs_the_struct(what, load::<Held<T>>);
}

/// A struct, whose field is that of the object of [`vnodes`].
#[derive(AData, Debug)]
struct Point {
    x: i64,
}

/// One that flattens it.
#[derive(AData, Debug)]
struct Flat {
    #[arbor(flatten)]
    point: Point,
}

/// A struct stored as a list, whose first field is that of the list of [`vnodes`].
#[derive(AData, Debug)]
#[arbor(positional)]
struct Tick {
    at:    i64,
    price: i64,
}

/// One whose last field is a later addition, which the values stored before it lack.
#[derive(AData, Debug)]
#[arbor(positional)]
struct Extended {
    at:    i64,
    price: Option<i64>,
}

/// A type stored as a list.
#[derive(AData, Clone, Debug)]
#[arbor(from = "Vec<i64>", into = "Vec<i64>")]
struct Path(Vec<i64>);

impl From<Vec<i64>> for Path {
    fn from(steps: Vec<i64>) -> Self {
        Self(steps)
    }
}

impl From<Path> for Vec<i64> {
    fn from(path: Path) -> Self {
        path.0
    }
}

/// A type written by hand, which one scalar holds.
#[derive(Debug)]
struct Celsius(i64);

impl AData for Celsius {
    type Mut<'t> = LeafMut<'t, i64>;
    type Ref<'t> = Leaf<'t, i64>;

    fn store<W: Writer>(&self, writer: &W, at: &VPath) -> AdbResult<()> {
        writer.put_scalar(at, self.0.to_scalar())
    }

    fn load<R: Reader>(reader: &R, at: &VPath) -> AdbResult<Self> {
        i64::from_scalar_owned(reader.leaf_at(at)?).map(Self)
    }
}

/// An enum with a variant of each shape, which it stores at the name of its tag.
#[derive(AData, Debug)]
enum External {
    Unit,
    Newtype(i64),
    Pair(i64, i64),
    Named { x: i64 },
}

/// The same, whose tag stands beside what the variant holds.
#[derive(AData, Debug)]
#[arbor(tag = "kind")]
enum Internal {
    Unit,
    Newtype(i64),
    Pair(i64, i64),
    Named { x: i64 },
}

/// The same, whose tag and payload each have a field.
#[derive(AData, Debug)]
#[arbor(tag = "kind", content = "of")]
enum Adjacent {
    Unit,
    Newtype(i64),
    Pair(i64, i64),
    Named { x: i64 },
}

/// An enum that tells its variants by their shapes, none of which any of [`vnodes`] has.
#[derive(AData, Debug)]
#[arbor(untagged)]
enum Untagged {
    Unit,
    Newtype(String),
    Pair(i64, i64),
    Named { y: i64 },
}

/// The value seven, the default of a field that names a function.
fn seven() -> i64 {
    7
}

/// Loads the number at `at`, or zero where there is none: the function of a field that may be missing.
fn or_zero<R: Reader>(reader: &R, at: &VPath) -> AdbResult<i64> {
    Ok(match reader.scalar_at(at)? {
        Some(Scalar::I64(n)) => n,
        _ => 0,
    })
}

/// A struct none of whose fields must be there, each for a reason of its own.
#[derive(AData, Clone, Debug)]
#[expect(dead_code, reason = "nothing reads a field that is never stored")]
struct Optional {
    option:    Option<i64>,
    #[arbor(alias = "x")]
    aliased:   Option<i64>,
    #[arbor(default)]
    default:   i64,
    #[arbor(default = "seven")]
    path:      i64,
    #[arbor(skip)]
    skipped:   i64,
    #[arbor(skip_store)]
    unstored:  i64,
    #[arbor(skip_load)]
    unloaded:  i64,
    #[arbor(load_with = "or_zero")]
    function:  i64,
    nested:    Empty,
    #[arbor(flatten)]
    flattened: Bare,
}

/// The same, stored as a list, but for what no list holds: an alias, and a flattened field.
#[derive(AData, Clone, Debug)]
#[arbor(positional)]
#[expect(dead_code, reason = "nothing reads a field that is never stored")]
struct OptionalList {
    option:   Option<i64>,
    #[arbor(default)]
    default:  i64,
    #[arbor(default = "seven")]
    path:     i64,
    #[arbor(skip)]
    skipped:  i64,
    #[arbor(skip_store)]
    unstored: i64,
    #[arbor(skip_load)]
    unloaded: i64,
    #[arbor(load_with = "or_zero")]
    function: i64,
    nested:   Empty,
}

/// A struct with no field.
#[derive(AData, Clone, Debug)]
struct Empty {}

/// A struct with no field, stored as a list.
#[derive(AData, Clone, Debug)]
#[arbor(positional)]
struct EmptyList {}

/// A struct that another one flattens, whose field may be missing.
#[derive(AData, Clone, Debug)]
struct Bare {
    bare: Option<i64>,
}

/// A type stored as such a struct.
#[derive(AData, Clone, Debug)]
#[arbor(from = "Bare", into = "Bare")]
struct Delegated(Option<i64>);

impl From<Bare> for Delegated {
    fn from(stored: Bare) -> Self {
        Self(stored.bare)
    }
}

impl From<Delegated> for Bare {
    fn from(delegated: Delegated) -> Self {
        Self {
            bare: delegated.0,
        }
    }
}

/// Declares an enum whose variants need nothing of what they hold, each for a reason of its own,
/// but the list or the object that holds it.
macro_rules! optional_enum {
    ($(#[$attribute:meta])* $name:ident) => {
        #[derive(AData, Debug)]
        #[expect(dead_code, reason = "nothing reads an element, nor a field, that is never stored")]
        $(#[$attribute])*
        enum $name {
            Unit,
            Unstored(#[arbor(skip)] i64),
            Nothing(),
            Pair(
                Option<i64>,
                #[arbor(default)] i64,
                #[arbor(skip)] i64,
                #[arbor(skip_load)] i64,
                #[arbor(load_with = "or_zero")] i64,
                Empty,
            ),
            Bare {},
            Named {
                option:    Option<i64>,
                #[arbor(default = "seven")]
                path:      i64,
                #[arbor(skip)]
                skipped:   i64,
                #[arbor(load_with = "or_zero")]
                function:  i64,
                #[arbor(flatten)]
                flattened: Bare,
            },
            Newtype(Optional),
        }
    };
}

optional_enum! {
    /// Such an enum, which stores each variant at the name of its tag.
    OptionalExternal
}

optional_enum! {
    /// The same, whose tag stands beside what the variant holds.
    #[arbor(tag = "kind")]
    OptionalInternal
}

optional_enum! {
    /// The same, whose tag and payload each have a field.
    #[arbor(tag = "kind", content = "of")]
    OptionalAdjacent
}

/// An enum with a value by default where nothing stands.
#[derive(AData, Debug)]
#[arbor(untagged)]
enum Fallback {
    Number(#[arbor(default)] i64),
}

/// An enum that holds itself in a struct, in a box written by hand,
/// before the variant that takes the leaf of [`vnodes`].
#[derive(AData, Debug)]
#[arbor(untagged)]
enum Chain {
    Link(Boxed<Held<Chain>>),
    End(i64),
}

/// A box written by hand, which holds what loads where it does.
#[derive(Debug)]
struct Boxed<T>(Box<T>);

impl<T: AData> AData for Boxed<T> {
    type Mut<'t> = T::Mut<'t>;
    type Ref<'t> = T::Ref<'t>;

    fn store<W: Writer>(&self, writer: &W, at: &VPath) -> AdbResult<()> {
        self.0.store(writer, at)
    }

    fn load<R: Reader>(reader: &R, at: &VPath) -> AdbResult<Self> {
        T::load(reader, at).map(|value| Self(Box::new(value)))
    }
}

/// What a read of a type whose parts may all be missing answers: it needs an object, or nothing.
const OPTIONAL: Answers = [Needs("object"), Needs("object"), Reads, Reads];

/// What a read of such a type that is stored as a list answers: it needs one, or nothing.
const OPTIONAL_LIST: Answers = [Needs("list"), Reads, Needs("list"), Reads];

/// What a read that needs the fields of a [`Point`] answers.
const POINT: Answers = [Needs("object"), Needs("object"), Reads, Lacks("/x")];

/// What a read that needs the end of a range answers: the object of [`vnodes`] lacks it.
const END: Answers = [Needs("object"), Needs("object"), Lacks("/end"), Lacks("/end")];

/// What a read that needs the start of a range answers.
const START: Answers = [Needs("object"), Needs("object"), Lacks("/start"), Lacks("/start")];

/// What a read of the first element of a list answers.
const FIRST: Answers = [Needs("list"), Reads, Needs("list"), Lacks("[0]")];

/// What a read that needs the variant of an external enum answers: the object of [`vnodes`] names none.
const VARIANT: Answers = [Needs("object"), Needs("object"), NoVariant(Some("x")), Lacks("")];

/// What a read that needs the tag of an [`Internal`] or of an [`Adjacent`] answers.
const TAGGED: Answers = [Needs("object"), Needs("object"), Lacks("/kind"), Lacks("/kind")];

#[test]
fn a_load_tells_the_vnode_that_stands_in_place_of_the_one_that_its_type_needs() {
    assert_loads::<i64>(LEAF);
    assert_loads::<Celsius>(LEAF);
    assert_loads::<Scalar>(LEAF);
    assert_loads::<String>([Mismatch("str"), Needs("leaf"), Needs("leaf"), Lacks("")]);
    assert_loads::<Bytes>([Mismatch("bytes"), Needs("leaf"), Needs("leaf"), Lacks("")]);
    #[cfg(feature = "bigint-as-scalar")]
    assert_loads::<num_bigint::BigInt>([Mismatch("bigint"), Needs("leaf"), Needs("leaf"), Lacks("")]);
    #[cfg(feature = "permissions")]
    assert_loads::<arbordb::perm::PublicKey>([Mismatch("pubkey"), Needs("leaf"), Needs("leaf"), Lacks("")]);

    assert_loads::<Vec<i64>>(LIST);
    assert_loads::<Path>(LIST);
    assert_loads::<BTreeMap<String, i64>>(OBJECT);
    assert_loads::<Point>(POINT);
    assert_loads::<Flat>(POINT);

    // A tuple and an array need a list of their own length, whatever else a longer one holds.
    assert_loads::<(i64,)>(LIST);
    assert_loads::<[i64; 1]>(LIST);
    assert_loads::<(i64, i64)>(PAIR);
    assert_loads::<[i64; 2]>(PAIR);
    assert_loads::<[i64; 0]>(NONE);

    // So does a positional struct, but for its last fields where each may be missing.
    assert_loads::<Tick>(PAIR);
    assert_loads::<Extended>(LIST);

    // A range needs its object, then each of its bounds, but for those that may be missing.
    assert_loads::<Range<i64>>(END);
    assert_loads::<RangeInclusive<i64>>(END);
    assert_loads::<RangeTo<i64>>(END);
    assert_loads::<RangeFrom<i64>>(START);
    assert_loads::<Range<Option<i64>>>(OPTIONAL);
    assert_loads::<RangeInclusive<Optional>>(OPTIONAL);
    assert_loads::<Held<RangeFrom<Delegated>>>(OPTIONAL);
    assert_loads::<RangeTo<Boxed<Optional>>>(OPTIONAL);

    // An option is `None` where nothing stands, and needs what the value that it may hold does.
    assert_loads::<Option<i64>>([Reads, Needs("leaf"), Needs("leaf"), Reads]);
    assert_loads::<Option<Vec<i64>>>([Needs("list"), Reads, Needs("list"), Reads]);

    // A dynamic value takes a vnode of any kind, but needs one.
    assert_loads::<Value>(ANY);
    assert_loads::<Box<Value>>(ANY);
    assert_loads::<Option<Value>>([Reads; 4]);

    // A struct whose fields may all be missing needs its object, whatever holds it, and whatever it holds.
    assert_loads::<Optional>(OPTIONAL);
    assert_loads::<Empty>(OPTIONAL);
    assert_loads::<Delegated>(OPTIONAL);
    assert_loads::<Boxed<Optional>>(OPTIONAL);
    assert_loads::<Option<Optional>>(OPTIONAL);
    assert_loads::<Held<Option<i64>>>(OPTIONAL);
    assert_loads::<Held<Held<Delegated>>>(OPTIONAL);
    assert_loads::<Held<Boxed<Optional>>>(OPTIONAL);

    // One stored as a list needs its list, which holds no more elements than it has fields.
    assert_loads::<OptionalList>(OPTIONAL_LIST);
    assert_loads::<Option<OptionalList>>(OPTIONAL_LIST);
    assert_loads::<EmptyList>([Needs("list"), Ends, Needs("list"), Reads]);

    // One field that must be there is enough: the struct needs its object, then the field.
    assert_loads::<Held<Celsius>>([Needs("object"), Needs("object"), Lacks("/at"), Lacks("/at")]);
    assert_loads::<Held<Held<i64>>>([Needs("object"), Needs("object"), Lacks("/at/at"), Lacks("/at/at")]);

    // The tag of an external enum is the first name of the object, whatever it names,
    // and so is that of a `Result` and of a `Bound`.
    assert_loads::<External>(VARIANT);
    assert_loads::<Result<i64, String>>(VARIANT);
    assert_loads::<Result<Optional, Option<i64>>>(VARIANT);
    assert_loads::<Bound<i64>>(VARIANT);
    assert_loads::<Bound<Optional>>(VARIANT);
    assert_loads::<Internal>(TAGGED);
    assert_loads::<Adjacent>(TAGGED);
    assert_loads::<Untagged>([NoVariant(None), NoVariant(None), NoVariant(None), Lacks("")]);
    assert_loads::<Chain>([Reads, NoVariant(None), NoVariant(None), Lacks("")]);
    assert_loads::<Fallback>([Reads, NoVariant(None), NoVariant(None), Reads]);

    // A type with no value takes no vnode.
    let none = Needs("none, as `!` has no value");
    assert_loads::<!>([none, none, none, Lacks("")]);
}

#[test]
fn the_payload_of_a_variant_is_told_as_the_type_of_what_it_holds() {
    // The elements of a pair stand in a list, one of which that of `vnodes` lacks, or beside the tag, by their numbers.
    for (name, answers) in [("Newtype", LEAF), ("Pair", PAIR), ("Named", POINT)] {
        // Without its payload, a value under external tagging has no tag either: `assert_loads` tells of it.
        let external = |vnode: Option<Value>| vnode.map(|vnode| object([(name, Some(vnode))]));
        let adjacent = |vnode| Some(object([("kind", Some(text(name))), ("of", vnode)]));

        assert_answers(name, name, answers, external, load::<External>);
        assert_answers(name, "of", answers, adjacent, load::<Adjacent>);
    }

    // A payload whose parts may all be missing is needed as a whole, an object or a list,
    // unless none stands beside the tag. A variant that stores none asks nothing of what stands there,
    // but for a tuple one, which needs a list with no element.
    let any = [Reads; 4];
    let nothing = [Needs("list"), Ends, Needs("list"), Reads];

    for (name, answers) in [
        ("Unit", any),
        ("Unstored", any),
        ("Nothing", nothing),
        ("Pair", OPTIONAL_LIST),
        ("Bare", OPTIONAL),
        ("Named", OPTIONAL),
        ("Newtype", OPTIONAL),
    ] {
        let external = |vnode: Option<Value>| vnode.map(|vnode| object([(name, Some(vnode))]));
        let adjacent = |vnode| Some(object([("kind", Some(text(name))), ("of", vnode)]));

        assert_answers(name, name, answers, external, load::<OptionalExternal>);
        assert_answers(name, "of", answers, adjacent, load::<OptionalAdjacent>);

        // Under internal tagging, the parts stand in the object that the tag was read from, an element by its number.
        let alone = table_of(&object([("kind", Some(text(name)))]));
        assert_eq!(load::<OptionalInternal>(&alone), None, "{name}");
    }

    // So is the payload of a `Result` or of a `Bound`, and an `Unbounded`, which has none, asks nothing either.
    for (name, answers, read) in [
        (
            "Ok",
            POINT,
            load::<Result<Point, (i64, i64)>> as fn(&Table) -> Option<String>,
        ),
        ("Err", PAIR, load::<Result<Point, (i64, i64)>>),
        ("Included", OPTIONAL, load::<Bound<Optional>>),
        ("Excluded", LEAF, load::<Bound<i64>>),
        ("Unbounded", any, load::<Bound<i64>>),
    ] {
        let standard = |vnode: Option<Value>| vnode.map(|vnode| object([(name, Some(vnode))]));

        assert_answers(name, name, answers, standard, read);
    }

    let first = |vnode| Some(object([("kind", Some(text("Newtype"))), ("0", vnode)]));
    let second = |vnode| {
        Some(object([
            ("kind", Some(text("Pair"))),
            ("0", Some(int(1))),
            ("1", vnode),
        ]))
    };
    let named = |vnode| Some(object([("kind", Some(text("Named"))), ("x", vnode)]));

    assert_answers("Newtype", "0", LEAF, first, load::<Internal>);
    assert_answers("Pair", "1", LEAF, second, load::<Internal>);
    assert_answers("Named", "x", LEAF, named, load::<Internal>);

    // The tag itself is a text, in a leaf.
    let tag = |vnode| Some(object([("kind", vnode)]));
    let answers = [Mismatch("str"), Needs("leaf"), Needs("leaf"), Lacks("")];

    assert_answers("the tag", "kind", answers, tag, load::<Internal>);
    assert_answers("the tag", "kind", answers, tag, load::<Adjacent>);
}

/// A signal, which says what it takes.
#[derive(AData, Debug)]
#[arbor(tag = "kind", expecting = "a signal")]
enum Signal {
    Start,
}

/// The same, which tells its variants by their shapes.
#[derive(AData, Debug)]
#[arbor(untagged, expecting = "a level")]
enum Level {
    Number(i64),
}

#[test]
fn an_enum_tells_the_value_that_no_variant_takes_by_its_tag_and_by_what_it_expects() {
    let table = table_of(&list([
        object([("kind", Some(text("Start")))]),
        object([("kind", Some(text("Stop")))]),
    ]));

    assert_matches!(
        table.read().unwrap().load::<Vec<Signal>>("v"),
        Err(AdbError::VariantNotFound {
            path,
            tag: Some(tag),
            expecting: Some("a signal"),
        }) if path.to_string() == "[1]" && tag == "Stop"
    );
    assert_matches!(
        table.read().unwrap().load::<Vec<Level>>("v"),
        Err(AdbError::VariantNotFound {
            path,
            tag: None,
            expecting: Some("a level"),
        }) if path.to_string() == "[0]"
    );
}

/// Asserts that `read`, through the accessor of a `T` from a snapshot, answers as `answers` tell,
/// at the root of a value and in a field of it.
#[track_caller]
fn assert_reads<T, V>(read: impl Fn(T::Ref<'static>) -> AdbResult<V>, answers: Answers)
where
    T: AData + 'static, {
    let what = type_name::<T>();
    let at_root = |table: &Table| refusal(read(table.read().unwrap().fetch("v").unwrap().unwrap()));
    let in_field = |table: &Table| {
        let held: ArborHeld<'static, T> = table.read().unwrap().fetch("v").unwrap().unwrap();

        refusal(read(held.at()))
    };

    assert_answers(what, "", answers, |vnode| vnode, at_root);
    assert_answers(what, "at", answers, held, in_field);
    assert_needs_the_struct(what, in_field);
}

/// Asserts that `read`, through the accessor of a `T` from a write, answers as `answers` tell,
/// at the root of a value and in a field of it.
#[track_caller]
fn assert_mut_reads<T, V>(read: impl for<'t> Fn(T::Mut<'t>) -> AdbResult<V>, answers: Answers)
where
    T: AData + 'static, {
    let what = type_name::<T>();
    let at_root = |table: &Table| {
        let w = table.write().unwrap();

        refusal(read(w.fetch_mut("v").unwrap().unwrap()))
    };
    let in_field = |table: &Table| {
        let w = table.write().unwrap();
        let held: ArborHeldMut<'_, T> = w.fetch_mut("v").unwrap().unwrap();

        refusal(read(held.at_mut()))
    };

    assert_answers(what, "", answers, |vnode| vnode, at_root);
    assert_answers(what, "at", answers, held, in_field);
    assert_needs_the_struct(what, in_field);
}

#[test]
fn an_accessor_tells_the_vnode_that_stands_in_place_of_the_one_that_it_reads() {
    assert_reads::<i64, _>(|leaf| leaf.get(), LEAF);
    assert_reads::<Scalar, _>(|leaf| leaf.get(), LEAF);
    assert_reads::<Vec<i64>, _>(|list| list.len(), LIST);
    assert_reads::<Vec<i64>, _>(|list| list.is_empty(), LIST);
    assert_reads::<Vec<i64>, _>(|list| list.get(0).map(|element| element.is_some()), LIST);
    assert_reads::<BTreeMap<String, i64>, _>(|map| map.keys(), OBJECT);
    assert_reads::<BTreeMap<String, i64>, _>(|map| map.len(), OBJECT);
    assert_reads::<BTreeMap<String, i64>, _>(|map| map.is_empty(), OBJECT);
    assert_reads::<Point, _>(|point| point.x().get(), POINT);
    assert_reads::<(i64, i64), _>(|pair| pair.elements().0.get(), FIRST);
    assert_reads::<[i64; 2], _>(|pair| pair.elements()[0].get(), FIRST);
    assert_reads::<Tick, _>(|tick| tick.at().get(), FIRST);
    assert_reads::<Range<i64>, _>(|range| range.get(), END);
    assert_reads::<Range<i64>, _>(|range| range.start().get(), START);
    assert_reads::<Result<i64, String>, _>(|result| result.get().map(drop), VARIANT);
    assert_reads::<Bound<i64>, _>(|bound| bound.get().map(drop), VARIANT);
    assert_reads::<External, _>(|variant| variant.variant(), OBJECT);
    assert_reads::<Internal, _>(|variant| variant.variant(), TAGGED);
    assert_reads::<Adjacent, _>(|variant| variant.variant(), TAGGED);
    assert_reads::<Value, _>(|value| value.kind(), ANY);
    assert_reads::<Value, _>(|value| value.get(), ANY);
    assert_reads::<Value, _>(|value| value.leaf().get(), LEAF);
    assert_reads::<Value, _>(|value| value.list().len(), LIST);
    assert_reads::<Value, _>(|value| value.map().keys(), OBJECT);

    assert_mut_reads::<i64, _>(|leaf| leaf.get(), LEAF);
    assert_mut_reads::<Scalar, _>(|leaf| leaf.get(), LEAF);
    assert_mut_reads::<Vec<i64>, _>(|list| list.len(), LIST);
    assert_mut_reads::<Vec<i64>, _>(|list| list.is_empty(), LIST);
    assert_mut_reads::<Vec<i64>, _>(|list| list.get(0).map(|element| element.is_some()), LIST);
    assert_mut_reads::<Vec<i64>, _>(|list| list.push(&2), LIST);
    assert_mut_reads::<BTreeMap<String, i64>, _>(|map| map.keys(), OBJECT);
    assert_mut_reads::<Point, _>(|point| point.x_mut().get(), POINT);
    assert_mut_reads::<(i64, i64), _>(|pair| pair.elements().0.get(), FIRST);
    assert_mut_reads::<[i64; 2], _>(|pair| pair.elements()[0].get(), FIRST);
    assert_mut_reads::<Tick, _>(|tick| tick.at_mut().get(), FIRST);
    assert_mut_reads::<Range<i64>, _>(|range| range.get(), END);
    assert_mut_reads::<Range<i64>, _>(|range| range.start().get(), START);
    assert_mut_reads::<Result<i64, String>, _>(|result| result.get().map(drop), VARIANT);
    assert_mut_reads::<Bound<i64>, _>(|bound| bound.get().map(drop), VARIANT);
    assert_mut_reads::<External, _>(|variant| variant.variant(), OBJECT);
    assert_mut_reads::<Internal, _>(|variant| variant.variant(), TAGGED);
    assert_mut_reads::<Adjacent, _>(|variant| variant.variant(), TAGGED);
    assert_mut_reads::<Value, _>(|value| value.kind(), ANY);
    assert_mut_reads::<Value, _>(|value| value.get(), ANY);
    assert_mut_reads::<Value, _>(|value| value.leaf().get(), LEAF);
    assert_mut_reads::<Value, _>(|value| value.list().len(), LIST);
    assert_mut_reads::<Value, _>(|value| value.map().keys(), OBJECT);
}

#[test]
fn a_read_that_asks_whether_a_vnode_is_there_finds_none_below_one_that_holds_no_such_child() {
    for (kind, vnode) in vnodes() {
        let Some(vnode) = vnode else {
            continue;
        };

        let table = table_of(&vnode);
        let r = table.read().unwrap();
        let w = table.write().unwrap();
        let map: Map<'_, i64> = r.fetch("v").unwrap().unwrap();
        let map_mut: MapMut<'_, i64> = w.fetch_mut("v").unwrap().unwrap();
        let there = kind == "object";

        assert_eq!(map.contains_key("x").unwrap(), there, "contains_key of a {kind}");
        assert_eq!(map.get("x").unwrap().is_some(), there, "get of a {kind}");
        assert_eq!(
            map_mut.get("x").unwrap().is_some(),
            there,
            "get of a {kind}, in a write"
        );
        assert_eq!(map_mut.remove("x").unwrap(), there, "remove of a {kind}");
        assert_eq!(
            r.get("v", "x").unwrap(),
            there.then_some(Scalar::I64(1)),
            "get in a {kind}"
        );
        assert_eq!(
            r.get_as::<i64>("v", "x").unwrap(),
            there.then_some(1),
            "get_as in a {kind}"
        );

        // An option there holds a value, whatever its kind, which the accessor of that value then tells of.
        let option: Opt<'_, i64> = r.fetch("v").unwrap().unwrap();
        let inner = option.get().unwrap().unwrap();
        assert!(option.is_some().unwrap(), "is_some of a {kind}");
        assert_eq!(inner.get().is_ok(), kind == "leaf", "the value of the option, a {kind}");
    }
}

/// A document, as the second version of an application stores it.
#[derive(AData, Debug)]
struct Document {
    pages: Vec<Page>,
}

/// A page, whose size the first version stored as a list, and each note as a text.
#[derive(AData, Debug)]
struct Page {
    size:  Size,
    notes: BTreeMap<String, Vec<String>>,
}

/// The size of a page.
#[derive(AData, Debug)]
struct Size {
    w: i64,
    h: i64,
}

#[test]
fn a_value_that_an_earlier_version_stored_is_told_where_its_type_parts_from_the_one_that_reads_it() {
    let size = || object([("w", Some(int(1))), ("h", Some(int(2)))]);
    let page = |size, notes| object([("size", Some(size)), ("notes", Some(notes))]);
    let refused = |second| {
        let first = page(size(), object([]));

        load::<Document>(&table_of(&object([("pages", Some(list([first, second])))])))
    };

    assert_eq!(refused(page(size(), object([("a", Some(list([text("note")])))]))), None);
    assert_eq!(
        refused(page(list([int(1), int(2)]), object([]))).unwrap(),
        "unexpected vnode at 'pages[1]/size': expected object, found list"
    );
    assert_eq!(
        refused(page(size(), object([("a", Some(text("note")))]))).unwrap(),
        "unexpected vnode at 'pages[1]/notes/a': expected list, found leaf"
    );
    assert_eq!(
        refused(page(object([("w", Some(int(1)))]), object([]))).unwrap(),
        "path not found: pages[1]/size/h"
    );

    // A type whose parts may all be missing tells as much: in a list, in a map,
    // and in place of the `None` of an option.
    let numbers = || list([int(1)]);

    assert_eq!(
        load::<Vec<Optional>>(&table_of(&numbers())).unwrap(),
        "unexpected vnode at '[0]': expected object, found leaf"
    );
    assert_eq!(
        load::<BTreeMap<String, Optional>>(&table_of(&object([("a", Some(numbers()))]))).unwrap(),
        "unexpected vnode at 'a': expected object, found list"
    );
    assert_eq!(
        load::<Held<Optional>>(&table_of(&held(Some(Value::Leaf(Scalar::Null))).unwrap())).unwrap(),
        "unexpected vnode at 'at': expected object, found leaf"
    );
}
