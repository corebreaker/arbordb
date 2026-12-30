//! A type whose parts may all be missing loads from a vnode of its own kind, or from nothing:
//! it takes no value of another type for one of its own.
//!
//! Such a type is a common one: the options of an application, each of which has a default.
//! None of its fields would tell that a leaf, or a list, stands in place of the object that should hold them:
//! each is as missing there as it is from an empty object.
//! An untagged enum that tries such a type before its other variants would then load any of their values as options,
//! and lose it with no error. So the type looks at its vnode first.
//!
//! Where nothing stands, such a type loads all the same, each of its fields by default:
//! an application may add a field of such a type to another one, and still read the values that it stored before.
//!
//! What each read answers of a vnode of another kind is told in `unexpected_vnodes.rs`,
//! and what a type that holds itself does where nothing stands, in `loads_that_come_back.rs`.

#![cfg(feature = "derive")]

use std::{
    any::type_name,
    assert_matches,
    cell::Cell,
    collections::BTreeMap,
    fmt::Debug,
    ops::{Bound, Range, RangeFrom},
    sync::Arc,
};

use arbordb::{
    access::{Reader, Writer},
    data::{AIdentifiable, ARef, Scalar},
    path::VPath,
    AData,
    AdbError,
    AdbResult,
    ArborDb,
    NodeKind,
    Table,
};

/// The options of an application, each of which may be missing.
#[derive(AData, Clone, Debug, PartialEq)]
struct Options {
    theme:   Option<String>,
    #[arbor(default)]
    retries: i64,
    #[arbor(default = "ten")]
    size:    i64,
}

/// The size of a page, where the options give none.
fn ten() -> i64 {
    10
}

/// Options that hold a value each.
fn options() -> Options {
    Options {
        theme:   Some(String::from("dark")),
        retries: 3,
        size:    20,
    }
}

/// Options that hold no value.
fn no_options() -> Options {
    Options {
        theme:   None,
        retries: 0,
        size:    10,
    }
}

/// A struct with no field.
#[derive(AData, Clone, Debug, PartialEq)]
struct Empty {}

/// A struct whose fields are never loaded.
#[derive(AData, Clone, Debug, Default, PartialEq)]
struct Unloaded {
    #[arbor(skip)]
    cached:  i64,
    #[arbor(skip_load)]
    written: i64,
}

/// A struct whose field a function loads, whatever stands there.
#[derive(AData, Clone, Debug, PartialEq)]
struct Counter {
    #[arbor(load_with = "or_zero")]
    count: i64,
}

/// Loads the number at `at`, or zero where there is none.
fn or_zero<R: Reader>(reader: &R, at: &VPath) -> AdbResult<i64> {
    Ok(match reader.scalar_at(at)? {
        Some(Scalar::I64(n)) => n,
        _ => 0,
    })
}

/// A struct that holds one whose fields may all be missing.
#[derive(AData, Clone, Debug, PartialEq)]
struct Nested {
    options: Options,
}

/// A struct that flattens one.
#[derive(AData, Clone, Debug, PartialEq)]
struct Flattening {
    #[arbor(flatten)]
    options: Options,
}

/// The same options, stored as a list, which holds no more elements than there are options.
#[derive(AData, Clone, Debug, PartialEq)]
#[arbor(positional)]
struct Listed {
    theme:   Option<String>,
    #[arbor(default)]
    retries: i64,
    #[arbor(default = "ten")]
    size:    i64,
}

/// Listed options that hold no value.
fn nothing_listed() -> Listed {
    Listed {
        theme:   None,
        retries: 0,
        size:    10,
    }
}

/// A type stored as one.
#[derive(AData, Clone, Debug, PartialEq)]
#[arbor(from = "Options", into = "Options")]
struct Stored(Options);

impl From<Options> for Stored {
    fn from(options: Options) -> Self {
        Self(options)
    }
}

impl From<Stored> for Options {
    fn from(stored: Stored) -> Self {
        stored.0
    }
}

/// A generic struct, whose fields may be missing where `T` may.
#[derive(AData, Clone, Debug, PartialEq)]
struct Pair<T> {
    left:  T,
    right: T,
}

/// A box written by hand, which holds what loads where it does.
#[derive(Clone, Debug, PartialEq)]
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

/// A choice between a `T`, tried first, and values of other kinds.
#[derive(AData, Clone, Debug, PartialEq)]
#[arbor(untagged)]
enum Choice<T> {
    First(T),
    Nothing,
    Number(i64),
    Text(String),
    Numbers(Vec<i64>),
}

/// The values of a choice that its first variant does not hold, but for the unit one.
fn others<T>() -> [Choice<T>; 4] {
    [
        Choice::Number(5),
        Choice::Text(String::from("five")),
        Choice::Numbers(vec![5]),
        Choice::Numbers(Vec::new()),
    ]
}

/// A table whose file `v` holds `value`.
fn table_of<T: AData>(value: &T) -> Table {
    let table = ArborDb::create_in_memory().unwrap().open_table("t").unwrap();
    let w = table.write().unwrap();

    w.store("v", value).unwrap();
    w.commit().unwrap();

    table
}

/// What the file `v` holds, once `value` is stored there, loaded as a `T`.
fn load_from<S: AData, T: AData>(value: &S) -> AdbResult<T> {
    let loaded = table_of(value).read().unwrap().load::<T>("v")?;

    Ok(loaded.expect("a value is stored there"))
}

/// Asserts that `value` loads as it was stored, at the root of a value and in a list.
#[track_caller]
fn assert_loads_back<T: AData + Clone + Debug + PartialEq>(value: T) {
    let values = vec![value.clone(), value.clone()];

    assert_eq!(load_from::<_, T>(&value).unwrap(), value, "as a `{}`", type_name::<T>());
    assert_eq!(load_from::<_, Vec<T>>(&values).unwrap(), values, "in a list");
}

/// Asserts that a choice between a `T` and values of other kinds keeps them all, those of `T` in `values` included.
#[track_caller]
fn assert_keeps<T: AData + Clone + Debug + PartialEq, const N: usize>(values: [T; N]) {
    assert_loads_back(Choice::<T>::Nothing);

    for choice in others().into_iter().chain(values.map(Choice::First)) {
        assert_loads_back(choice);
    }
}

#[test]
fn an_untagged_enum_keeps_its_values_whatever_the_reason_why_none_of_the_parts_of_its_first_variant_must_be_there() {
    assert_keeps([options(), no_options()]);
    assert_keeps([Empty {}]);
    assert_keeps([Unloaded::default()]);
    assert_keeps([Counter {
        count: 1,
    }]);
    assert_keeps([Nested {
        options: options(),
    }]);
    assert_keeps([Flattening {
        options: options(),
    }]);
    assert_keeps([Stored(options()), Stored(no_options())]);
    assert_keeps([Boxed(Box::new(options()))]);
    assert_keeps([Pair {
        left:  options(),
        right: no_options(),
    }]);
    assert_keeps([Pair {
        left:  Some(1_i64),
        right: None,
    }]);
    assert_keeps([Some(1_i64)..None, None..None]);
    assert_keeps([options().., no_options()..]);

    // A choice may be tried within another one.
    assert_loads_back(Choice::<Choice<Options>>::First(Choice::Number(5)));
    assert_loads_back(Choice::<Choice<Options>>::First(Choice::First(options())));

    // An option is stored bare: its `None` is the leaf of a unit variant, and it takes no other vnode for its value.
    for choice in others() {
        assert_loads_back::<Choice<Option<Options>>>(choice);
    }
    assert_loads_back(Choice::First(Some(options())));
    assert_loads_back(Choice::First(None::<Options>));
}

#[test]
fn a_positional_struct_whose_fields_may_all_be_missing_takes_no_vnode_but_a_list_as_long_as_it_at_most() {
    assert_loads_back(Choice::First(nothing_listed()));
    assert_loads_back(Choice::First(Listed {
        theme: Some(String::from("dark")),
        ..nothing_listed()
    }));

    assert_loads_back(Choice::<Listed>::Nothing);
    assert_loads_back(Choice::<Listed>::Number(5));
    assert_loads_back(Choice::<Listed>::Text(String::from("five")));

    // A list is of its kind: it takes one that lacks some of its fields, or all of them,
    // as a struct stored as an object takes an empty one, but none that holds an element it does not know.
    let numbers = |numbers: &[i64]| load_from::<_, Choice<Listed>>(&numbers.to_vec()).unwrap();

    assert_eq!(numbers(&[]), Choice::First(nothing_listed()));
    assert_eq!(numbers(&[5]), Choice::Numbers(vec![5]));

    let longer = (None::<String>, 3_i64, 20_i64, 4_i64, 5_i64);
    assert_matches!(
        load_from::<_, Choice<Listed>>(&longer),
        Err(AdbError::VariantNotFound { .. })
    );
    assert_eq!(
        load_from::<_, Listed>(&longer).unwrap_err().to_string(),
        "unexpected vnode at '[3]': expected the end of the list, found leaf"
    );
}

/// A profile, as the first version of an application stored it.
#[derive(AData)]
struct FirstProfile {
    name: String,
}

/// The same, once a later version added fields to it, each of a type whose parts may all be missing.
#[derive(AData, Debug, PartialEq)]
struct Profile {
    name:      String,
    options:   Options,
    empty:     Empty,
    unloaded:  Unloaded,
    counter:   Counter,
    nested:    Nested,
    #[arbor(flatten)]
    flattened: Flattening,
    listed:    Listed,
    stored:    Stored,
    boxed:     Boxed<Options>,
    pair:      Pair<Options>,
    range:     Range<Options>,
    from:      RangeFrom<Option<i64>>,
    choice:    Choice<Options>,
}

#[test]
fn a_field_whose_parts_may_all_be_missing_loads_by_default_from_a_value_stored_before_it_was_added() {
    let name = String::from("Alice");
    let stored = FirstProfile {
        name: name.clone(),
    };

    // Each field takes its own default, that of a function included, rather than the default of its type.
    assert_eq!(
        load_from::<_, Profile>(&stored).unwrap(),
        Profile {
            name,
            options: no_options(),
            empty: Empty {},
            unloaded: Unloaded::default(),
            counter: Counter {
                count: 0,
            },
            nested: Nested {
                options: no_options(),
            },
            flattened: Flattening {
                options: no_options(),
            },
            listed: nothing_listed(),
            stored: Stored(no_options()),
            boxed: Boxed(Box::new(no_options())),
            pair: Pair {
                left:  no_options(),
                right: no_options(),
            },
            range: no_options()..no_options(),
            from: None..,
            choice: Choice::First(no_options()),
        }
    );
}

/// A `T` in a field.
#[derive(AData, Debug, PartialEq)]
struct Held<T> {
    choice: T,
}

/// A choice between options, in a box that the enum gives by default, and a number.
#[derive(AData, Debug, PartialEq)]
#[arbor(untagged)]
enum Defaulted {
    First(#[arbor(default = "no_boxed_options")] Boxed<Options>),
    Number(i64),
}

/// No options, in a box.
fn no_boxed_options() -> Boxed<Options> {
    Boxed(Box::new(no_options()))
}

/// A choice that its field gives by default.
#[derive(AData, Debug, PartialEq)]
struct HeldByDefault {
    #[arbor(default = "no_choice")]
    choice: Choice<Stored>,
}

/// A choice that holds nothing.
fn no_choice() -> Choice<Stored> {
    Choice::Nothing
}

#[test]
fn an_untagged_enum_loads_from_nothing_by_no_type_that_the_derive_does_not_see_through() {
    let nothing = BTreeMap::<String, i64>::new();

    assert_eq!(
        load_from::<_, Held<Choice<Options>>>(&nothing).unwrap(),
        Held {
            choice: Choice::First(no_options()),
        }
    );

    // Another enum does so in turn.
    assert_eq!(
        load_from::<_, Held<Choice<Choice<Options>>>>(&nothing).unwrap(),
        Held {
            choice: Choice::First(Choice::First(no_options())),
        }
    );

    // An option is `None` there, whatever the type of its value.
    assert_eq!(
        load_from::<_, Held<Choice<Option<Boxed<Options>>>>>(&nothing).unwrap(),
        Held {
            choice: Choice::First(None),
        }
    );

    // Such a type may lead back to the enum, and never end: the enum does not try it there, whatever it holds.
    assert_matches!(
        load_from::<_, Held<Choice<Boxed<Options>>>>(&nothing),
        Err(AdbError::PathNotFound(path)) if path.to_string() == "choice"
    );
    assert_matches!(
        load_from::<_, Held<Choice<Stored>>>(&nothing),
        Err(AdbError::PathNotFound(path)) if path.to_string() == "choice"
    );

    // A default needs no vnode, that of the element as that of the field.
    assert_eq!(
        load_from::<_, Held<Defaulted>>(&nothing).unwrap(),
        Held {
            choice: Defaulted::First(no_boxed_options()),
        }
    );
    assert_eq!(
        load_from::<_, HeldByDefault>(&nothing).unwrap(),
        HeldByDefault {
            choice: no_choice(),
        }
    );
}

#[test]
fn a_result_or_a_bound_needs_its_object_even_where_what_it_holds_may_be_missing() {
    // So an untagged enum keeps its values, whichever variant either is of.
    assert_keeps([Ok(options()), Ok(no_options()), Err(Some(1_i64)), Err(None)]);
    assert_keeps([
        Bound::Included(options()),
        Bound::Excluded(no_options()),
        Bound::Unbounded,
    ]);

    // Nothing tells the variant where nothing stands, as for a derived enum with a tag.
    let nothing = BTreeMap::<String, i64>::new();
    assert_matches!(
        load_from::<_, Held<Result<Options, Option<i64>>>>(&nothing),
        Err(AdbError::PathNotFound(path)) if path.to_string() == "choice"
    );
    assert_matches!(
        load_from::<_, Held<Bound<Options>>>(&nothing),
        Err(AdbError::PathNotFound(path)) if path.to_string() == "choice"
    );
    assert_matches!(
        load_from::<_, Held<Tagged>>(&nothing),
        Err(AdbError::PathNotFound(path)) if path.to_string() == "choice"
    );
}

/// A point, each of whose fields must be there.
#[derive(AData, Clone, Debug, PartialEq)]
struct Point {
    x: i64,
    y: i64,
}

/// A choice between two structs, whose first variant takes the objects of the second one.
#[derive(AData, Clone, Debug, PartialEq)]
#[arbor(untagged)]
enum OptionsFirst {
    Options(Options),
    Point(Point),
}

/// The same choice, the other way round.
#[derive(AData, Clone, Debug, PartialEq)]
#[arbor(untagged)]
enum OptionsLast {
    Point(Point),
    Options(Options),
}

#[test]
fn an_untagged_enum_tells_two_structs_apart_where_the_one_whose_fields_may_all_be_missing_comes_last() {
    let point = Point {
        x: 1,
        y: 2,
    };

    assert_loads_back(OptionsLast::Point(point.clone()));
    assert_loads_back(OptionsLast::Options(options()));
    assert_loads_back(OptionsLast::Options(no_options()));

    // An object may hold fields that its type does not know: the first variant that loads wins, as with Serde.
    assert_eq!(
        load_from::<_, OptionsFirst>(&OptionsFirst::Point(point)).unwrap(),
        OptionsFirst::Options(no_options())
    );
}

/// A struct with a field that must be there, after one that may be missing.
#[derive(AData, Debug, PartialEq)]
struct Account {
    options: Options,
    name:    String,
}

/// An enum that stores its tag.
#[derive(AData, Debug, PartialEq)]
enum Tagged {
    Unit,
}

/// A read accessor of the caller's own, which keeps the reader that `fetch` opens it on.
struct Raw<'t> {
    /// The reader.
    reader: Arc<dyn Reader + 't>,
    /// The path the accessor was opened at, the root of the value.
    base:   VPath,
}

impl AIdentifiable for Raw<'_> {
    fn path(&self) -> &VPath {
        &self.base
    }
}

impl<'t> ARef<'t> for Raw<'t> {
    fn open(reader: Arc<dyn Reader + 't>, base: VPath) -> Self {
        Self {
            reader,
            base,
        }
    }
}

/// A reader that notes whether a `load` asks for the kind of the root.
struct Noting<'t> {
    /// The reader that answers.
    reader: Arc<dyn Reader + 't>,
    /// Whether it does.
    asked:  Cell<bool>,
}

impl Reader for Noting<'_> {
    fn scalar_at(&self, at: &VPath) -> AdbResult<Option<Scalar>> {
        self.reader.scalar_at(at)
    }

    fn kind_at(&self, at: &VPath) -> AdbResult<Option<NodeKind>> {
        self.asked.set(self.asked.get() || at.is_root());

        self.reader.kind_at(at)
    }

    fn len_at(&self, at: &VPath) -> AdbResult<usize> {
        self.reader.len_at(at)
    }

    fn keys_at(&self, at: &VPath) -> AdbResult<Vec<String>> {
        self.reader.keys_at(at)
    }

    fn exists_at(&self, at: &VPath) -> AdbResult<bool> {
        self.reader.exists_at(at)
    }
}

/// Whether the `load` of `value` looks at its own vnode, the root, before it loads each of its parts.
fn looks_at_its_vnode<T: AData + Debug + PartialEq>(value: &T) -> bool {
    let table = table_of(value);
    let raw: Raw<'_> = table.read().unwrap().fetch("v").unwrap().unwrap();
    let noting = Noting {
        reader: raw.reader,
        asked:  Cell::new(false),
    };

    assert_eq!(T::load(&noting, &raw.base).unwrap(), *value);

    noting.asked.get()
}

#[test]
fn a_type_looks_at_its_vnode_only_where_none_of_its_parts_must_be_there() {
    assert!(looks_at_its_vnode(&options()));
    assert!(looks_at_its_vnode(&Nested {
        options: options(),
    }));

    // One field that must be there tells of its vnode by itself, whatever the others are.
    assert!(!looks_at_its_vnode(&Account {
        options: options(),
        name:    String::from("Alice"),
    }));

    assert!(!looks_at_its_vnode(&Held {
        choice: 1_i64,
    }));
    assert!(!looks_at_its_vnode(&Held {
        choice: vec![1_i64],
    }));
    assert!(!looks_at_its_vnode(&Held {
        choice: BTreeMap::from([(String::from("a"), 1_i64)]),
    }));
    assert!(!looks_at_its_vnode(&Held {
        choice: Tagged::Unit,
    }));
    assert!(!looks_at_its_vnode(&Held {
        choice: Ok::<_, Options>(options()),
    }));
    assert!(!looks_at_its_vnode(&Held {
        choice: Bound::Included(options()),
    }));

    // An untagged enum must be there, unless one of its variants loads from nothing.
    assert!(!looks_at_its_vnode(&Held {
        choice: Choice::<Boxed<Options>>::Number(1),
    }));
    assert!(looks_at_its_vnode(&Held {
        choice: Choice::<Options>::Number(1),
    }));
}
