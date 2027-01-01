//! Definitions that Rust takes, and that `#[derive(AData)]` takes too, whatever their names, their parameters,
//! their size, the layout of their values, and what stands around them.
//!
//! The derive sees the definition alone. Its code stands beside it, among items and traits that the derive never sees,
//! and holds the names that the definition gives: so it names all else in a way that nothing there can change.
//! The compiler checks most of each case as it builds this file;
//! a unit test of the derive reads the names that its code holds, for every shape and every attribute (`bare_names`).
//!
//! What a definition gets wrong, and that the compiler alone can tell, as a field whose type is not `AData`,
//! is reported where the definition says it (the cases under `tests/ui/definitions`).

#![cfg(feature = "derive")]

use std::{fmt::Debug, marker::PhantomData};

use arbordb::{
    access::{Reader, Writer},
    data::{encodes_as_stored, AFlatten, FieldNames, Scalar},
    index::AIndexed,
    path::VPath,
    AData,
    AdbResult,
    ArborDb,
    Table,
    Value,
};

/// A table whose file `v` holds `value`, which loads back from it,
/// and is stored as the same bytes, whether through its `store` or straight away.
#[track_caller]
fn table_of<T: AData + Debug + PartialEq>(value: &T) -> Table {
    assert!(encodes_as_stored(value).unwrap(), "{value:?}");

    let db = ArborDb::create_in_memory().unwrap();
    let table = db.open_table("t").unwrap();
    let w = table.write().unwrap();

    w.store("v", value).unwrap();
    assert_eq!(w.load::<T>("v").unwrap().as_ref(), Some(value));
    w.commit().unwrap();

    table
}

/// Checks that `value` is stored as `expected`, and loads back.
#[track_caller]
fn stored_as<T: AData + Debug + PartialEq>(value: &T, expected: Value) {
    let table = table_of(value);

    assert_eq!(table.read().unwrap().load_value("v").unwrap(), Some(expected));
}

/// The read accessor of the `T` that `table` holds.
fn view<T: AData>(table: &Table) -> T::Ref<'static> {
    table.read().unwrap().fetch("v").unwrap().unwrap()
}

/// Edits the `T` that `table` holds through its write accessor.
fn edit<T: AData>(table: &Table, edit: impl FnOnce(T::Mut<'_>)) {
    let w = table.write().unwrap();

    edit(w.fetch_mut("v").unwrap().unwrap());
    w.commit().unwrap();
}

/// The names of the indexes that `T` declares.
fn indexes<T: AIndexed>() -> Vec<String> {
    T::index_defs("*").iter().map(|def| def.name().to_string()).collect()
}

fn object<const N: usize>(fields: [(&str, Value); N]) -> Value {
    Value::Node(
        fields
            .map(|(name, value)| (String::from(name), value))
            .into_iter()
            .collect(),
    )
}

fn int(value: i64) -> Value {
    Value::Leaf(Scalar::I64(value))
}

/// Functions with the names of what the code of the derive passes to them, which attributes give.
mod functions {
    use arbordb::{
        access::{Reader, Writer},
        data::Scalar,
        path::VPath,
        AData,
        AdbError,
        AdbResult,
    };

    /// A default.
    pub fn at() -> i64 {
        7
    }

    /// Whether `n` is zero.
    pub fn value(n: &i64) -> bool {
        *n == 0
    }

    /// Stores `n` doubled.
    pub fn writer<W: Writer>(n: &i64, to: &W, path: &VPath) -> AdbResult<()> {
        (n * 2).store(to, path)
    }

    /// Loads a number stored doubled.
    pub fn reader<R: Reader>(from: &R, path: &VPath) -> AdbResult<i64> {
        Ok(i64::load(from, path)? / 2)
    }

    /// An error of the application, which converts to that of ArborDb.
    pub enum Refusal {
        Negative(i64),
        Store(AdbError),
    }

    impl From<AdbError> for Refusal {
        fn from(error: AdbError) -> Self {
            Self::Store(error)
        }
    }

    impl From<Refusal> for AdbError {
        fn from(refusal: Refusal) -> Self {
            match refusal {
                Refusal::Negative(n) => Self::Conversion(format!("{n} is negative")),
                Refusal::Store(error) => error,
            }
        }
    }

    /// Stores `n` unless it is negative, and returns it: a function may return any value, and any error that converts.
    pub fn positive<W: Writer>(n: &i64, to: &W, path: &VPath) -> Result<i64, Refusal> {
        if *n < 0 {
            return Err(Refusal::Negative(*n));
        }

        n.store(to, path)?;

        Ok(*n)
    }

    /// Stores `n` through a writer of any type.
    pub fn through_any(n: &i64, to: &dyn Writer, path: &VPath) -> AdbResult<()> {
        to.put_scalar(path, Scalar::I64(*n))
    }

    #[derive(AData, Debug, PartialEq)]
    pub struct Checked {
        #[arbor(store_with = "positive")]
        pub n:   i64,
        #[arbor(store_with = "through_any")]
        pub any: i64,
    }

    #[derive(AData, Debug, PartialEq)]
    pub enum CheckedChoice {
        Pair(
            #[arbor(store_with = "positive")] i64,
            #[arbor(store_with = "through_any")] i64,
        ),
    }

    #[derive(AData, Debug, PartialEq)]
    pub struct Record {
        #[arbor(store_with = "writer", load_with = "reader")]
        pub doubled: i64,
        #[arbor(skip, default = "at")]
        pub kept:    i64,
        #[arbor(skip_store_if = "value", default)]
        pub spent:   i64,
    }

    #[derive(AData, Debug, PartialEq)]
    pub enum Choice {
        Doubled(#[arbor(store_with = "writer", load_with = "reader")] i64),
        Kept(#[arbor(skip, default = "at")] i64, i64),
        Spent(i64, #[arbor(skip_store_if = "value", default)] i64),
    }
}

#[test]
fn an_attribute_gives_a_function_of_any_name() {
    use functions::{Choice, Record};

    stored_as(
        &Record {
            doubled: 3,
            kept:    7,
            spent:   0,
        },
        object([("doubled", int(6))]),
    );

    stored_as(&Choice::Doubled(3), object([("Doubled", int(6))]));
    stored_as(&Choice::Kept(7, 1), object([("Kept", Value::List(vec![int(1)]))]));
    stored_as(&Choice::Spent(1, 0), object([("Spent", Value::List(vec![int(1)]))]));
}

#[test]
fn an_attribute_gives_a_function_that_returns_what_it_will_or_takes_any_writer() {
    use functions::{Checked, CheckedChoice};

    stored_as(
        &Checked {
            n:   3,
            any: 4,
        },
        object([("any", int(4)), ("n", int(3))]),
    );
    stored_as(
        &CheckedChoice::Pair(3, 4),
        object([("Pair", Value::List(vec![int(3), int(4)]))]),
    );

    // An error of its own refuses the value.
    let table = ArborDb::create_in_memory().unwrap().open_table("t").unwrap();
    let w = table.write().unwrap();

    for refused in [
        w.store(
            "v",
            &Checked {
                n:   -1,
                any: 4,
            },
        ),
        w.store("v", &CheckedChoice::Pair(-1, 4)),
    ] {
        assert!(refused.unwrap_err().to_string().ends_with("-1 is negative"));
    }
}

/// Items with the names of what the code of the derive binds: each is a value, which a pattern of its name would match.
#[allow(dead_code, non_camel_case_types, non_upper_case_globals)]
mod items {
    use arbordb::AData;

    const at: i64 = 0;
    const base: i64 = 0;
    const candidate: i64 = 0;
    static error: i64 = 0;
    static payload: i64 = 0;
    static reader: i64 = 0;
    static writer: i64 = 0;
    struct entries;
    struct pattern;
    struct tag;
    struct target;
    struct value;

    #[derive(AData, Debug, PartialEq)]
    #[arbor(index(name = "by_id", columns(id, place.x)))]
    pub struct Record {
        #[arbor(alias = "key", default)]
        pub id:    i64,
        #[arbor(flatten)]
        pub place: Place,
    }

    #[derive(AData, Debug, PartialEq)]
    pub struct Place {
        pub x: i64,
    }

    #[derive(AData, Debug, PartialEq)]
    pub enum External {
        Unit,
        Pair(i64, i64),
        Named { id: i64 },
    }

    #[derive(AData, Debug, PartialEq)]
    #[arbor(tag = "kind", content = "of")]
    pub enum Adjacent {
        Unit,
        Pair(i64, i64),
        Named { id: i64 },
    }

    #[derive(AData, Debug, PartialEq)]
    #[arbor(untagged)]
    pub enum Untagged {
        Unit,
        Pair(i64, i64),
        Named { id: i64 },
    }

    #[derive(AData, Clone, Debug, PartialEq)]
    #[arbor(try_from = "i64", into = "i64")]
    pub struct Positive(pub i64);

    impl TryFrom<i64> for Positive {
        type Error = String;

        fn try_from(n: i64) -> Result<Self, String> {
            if n > 0 {
                Ok(Self(n))
            } else {
                Err(format!("{n} is not positive"))
            }
        }
    }

    impl From<Positive> for i64 {
        fn from(positive: Positive) -> Self {
            positive.0
        }
    }
}

#[test]
fn a_module_holds_values_of_any_name_beside_a_definition() {
    use items::{Adjacent, External, Place, Positive, Record, Untagged};

    let record = Record {
        id:    1,
        place: Place {
            x: 2,
        },
    };
    let table = table_of(&record);

    edit::<Record>(&table, |record| record.place_mut().x_mut().set(&3).unwrap());
    assert_eq!(view::<Record>(&table).place().x().get().unwrap(), 3);
    assert_eq!(indexes::<Record>(), ["by_id"]);

    for value in [
        External::Unit,
        External::Pair(1, 2),
        External::Named {
            id: 1,
        },
    ] {
        table_of(&value);
    }

    for value in [
        Adjacent::Unit,
        Adjacent::Pair(1, 2),
        Adjacent::Named {
            id: 1,
        },
    ] {
        table_of(&value);
    }

    for value in [
        Untagged::Unit,
        Untagged::Pair(1, 2),
        Untagged::Named {
            id: 1,
        },
    ] {
        table_of(&value);
    }

    let table = table_of(&Positive(1));

    edit::<Positive>(&table, |positive| positive.set(&-1).unwrap());

    let refused = table.read().unwrap().load::<Positive>("v").unwrap_err();
    assert!(refused.to_string().contains("-1 is not positive"), "{refused}");
}

/// Constant parameters with the names of what the code of the derive binds, or of an item of the module.
#[allow(dead_code, non_upper_case_globals)]
mod constants {
    use arbordb::AData;

    /// A type with the name of a parameter below.
    pub struct N;

    #[derive(AData, Debug, PartialEq)]
    #[arbor(index(name = "by_id", columns(id)))]
    pub struct Record<
        const at: usize,
        const base: usize,
        const pattern: usize,
        const reader: usize,
        const writer: usize,
    > {
        pub id: i64,
    }

    #[derive(AData, Debug, PartialEq)]
    pub enum Event<const at: usize, const payload: usize, const reader: usize, const tag: usize, const writer: usize> {
        Pair(i64, i64),
        Named { id: i64 },
    }

    /// Its parameter has the name of the type above, which its impls name all the same.
    #[derive(AData, Debug, PartialEq)]
    pub struct Cells<const N: usize> {
        pub cells:  Vec<i64>,
        pub inside: Vec<Cells<{ N }>>,
        pub others: Vec<Self>,
    }

    /// Its parameter has its own name.
    #[derive(AData, Debug, PartialEq)]
    pub struct Size<const Size: usize> {
        pub id: i64,
    }
}

#[test]
fn a_constant_parameter_has_any_name() {
    use constants::{Cells, Event, Record, Size};

    let table = table_of(&Record::<1, 2, 3, 4, 5> {
        id: 1,
    });
    assert_eq!(view::<Record<1, 2, 3, 4, 5>>(&table).id().get().unwrap(), 1);
    assert_eq!(indexes::<Record<1, 2, 3, 4, 5>>(), ["by_id"]);

    table_of(&Event::<1, 2, 3, 4, 5>::Pair(1, 2));
    table_of(&Event::<1, 2, 3, 4, 5>::Named {
        id: 1,
    });

    let empty = || Cells::<3> {
        cells:  vec![1],
        inside: Vec::new(),
        others: Vec::new(),
    };
    let table = table_of(&Cells {
        cells:  Vec::new(),
        inside: vec![empty()],
        others: vec![empty()],
    });
    let inside: constants::ArborCells<'static, 3> = view::<Cells<3>>(&table).inside().get(0).unwrap().unwrap();
    assert_eq!(inside.cells().get(0).unwrap().unwrap().get().unwrap(), 1);

    table_of(&Size::<3> {
        id: 1,
    });
}

/// Types with the names of primitive ones, whose place they take here.
#[allow(non_camel_case_types)]
mod primitives {
    use arbordb::AData;

    #[derive(AData, Debug, PartialEq)]
    #[arbor(index(name = "by_id", columns(id)))]
    pub struct str {
        #[arbor(alias = "key")]
        pub id: i64,
    }

    #[derive(AData, Debug, PartialEq)]
    #[arbor(tag = "kind")]
    pub enum bool {
        Yes,
        No { why: String },
    }

    #[derive(AData, Debug, PartialEq)]
    #[arbor(index(name = "by_text", columns(text.id)))]
    pub struct u32 {
        pub text: str,
        pub sure: bool,
    }

    /// Its parameters take the names of primitive types too.
    #[allow(clippy::builtin_type_shadow)]
    #[derive(AData, Debug, PartialEq)]
    pub struct Both<u8, usize> {
        pub first:  u8,
        pub second: usize,
    }
}

#[test]
fn a_type_or_a_parameter_has_the_name_of_a_primitive_type() {
    use primitives::Both;

    let table = table_of(&primitives::u32 {
        text: primitives::str {
            id: 1,
        },
        sure: primitives::bool::No {
            why: String::from("maybe"),
        },
    });

    assert_eq!(view::<primitives::u32>(&table).text().id().get().unwrap(), 1);
    assert_eq!(indexes::<primitives::str>(), ["by_id"]);
    assert_eq!(indexes::<primitives::u32>(), ["by_text"]);
    table_of(&primitives::bool::Yes);
    table_of(&Both {
        first:  1_i64,
        second: String::from("two"),
    });
}

/// A module where no name of the prelude stands: neither a type, as `Option`, nor a trait, as `Clone`.
#[no_implicit_prelude]
mod bare {
    use ::std::{cmp::PartialEq, fmt::Debug, string::String, vec::Vec};

    use ::arbordb::AData;

    #[derive(AData, Debug, PartialEq)]
    #[arbor(index(name = "by_id", columns(id, place.name)))]
    pub struct Record {
        #[arbor(alias = "key", default)]
        pub id:    i64,
        #[arbor(flatten)]
        pub place: Place,
        pub inner: Vec<Record>,
    }

    #[derive(AData, Debug, PartialEq)]
    pub struct Place {
        pub name: String,
    }

    #[derive(AData, Debug, PartialEq)]
    pub enum External {
        Unit,
        Pair(i64, i64),
    }

    #[derive(AData, Debug, PartialEq)]
    #[arbor(untagged)]
    pub enum Untagged {
        Pair(i64, i64),
        Named { id: i64 },
    }
}

#[test]
fn a_module_leaves_the_prelude_out() {
    use bare::{External, Place, Record, Untagged};

    let record = |id, inner| Record {
        id,
        place: Place {
            name: String::from("here"),
        },
        inner,
    };
    let table = table_of(&record(1, vec![record(2, Vec::new())]));

    let inner = view::<Record>(&table).inner().get(0).unwrap().unwrap();
    assert_eq!(inner.place().name().get().unwrap(), "here");
    assert_eq!(indexes::<Record>(), ["by_id"]);

    table_of(&External::Unit);
    assert_eq!(
        view::<External>(&table_of(&External::Pair(1, 2))).variant().unwrap(),
        "Pair"
    );
    table_of(&Untagged::Named {
        id: 1,
    });
    table_of(&Untagged::Pair(1, 2));
}

/// A trait that gives every value methods with the names of those that the code of the derive could call.
#[allow(dead_code, clippy::wrong_self_convention)]
mod methods {
    use arbordb::AData;

    pub trait Overloaded: Sized {
        fn as_str(self) {}
        fn child_index(self) {}
        fn child_name(self) {}
        fn clone(self) {}
        fn holds(self) {}
        fn into_iter(self) {}
        fn map_err(self) {}
        fn meets(self) {}
        fn next(self) {}
        fn ok_or_else(self) {}
        fn push(self) {}
        fn to_owned(self) {}
        fn with_alias(self) {}
        fn with_capacity(self) {}
        fn with_nulls(self) {}
    }

    impl<T> Overloaded for T {}

    #[derive(AData, Debug, PartialEq)]
    #[arbor(index(name = "by_id", columns(id, place.x), unique(nulls-not-distinct)))]
    pub struct Record {
        #[arbor(alias = "key")]
        pub id:    i64,
        #[arbor(flatten)]
        pub place: Place,
        #[arbor(flatten)]
        pub time:  Time,
    }

    #[derive(AData, Debug, PartialEq)]
    pub struct Place {
        pub x: i64,
    }

    #[derive(AData, Debug, PartialEq)]
    pub struct Time {
        pub hour: i64,
    }

    #[derive(AData, Debug, PartialEq)]
    pub enum External {
        Unit,
        Pair(i64, i64),
        Named { id: i64 },
    }

    #[derive(AData, Debug, PartialEq)]
    #[arbor(tag = "kind", expecting = "a unit, or a pair")]
    pub enum Internal {
        Unit,
        Pair(i64, i64),
    }
}

#[test]
fn a_trait_gives_every_value_methods_of_any_name() {
    use methods::{External, Internal, Place, Record, Time};

    let table = table_of(&Record {
        id:    1,
        place: Place {
            x: 2,
        },
        time:  Time {
            hour: 3,
        },
    });

    assert_eq!(view::<Record>(&table).place().x().get().unwrap(), 2);
    assert_eq!(indexes::<Record>(), ["by_id"]);

    for value in [
        External::Unit,
        External::Pair(1, 2),
        External::Named {
            id: 1,
        },
    ] {
        table_of(&value);
    }

    table_of(&Internal::Pair(1, 2));

    let table = table_of(&Internal::Unit);
    assert_eq!(view::<Internal>(&table).variant().unwrap(), "Unit");
}

/// Whether `n` is zero.
fn is_zero(n: &u64) -> bool {
    *n == 0
}

/// A header whose fields stand where no reference to one may, a `u64` at an address that is no multiple of eight:
/// each is copied out of it.
#[derive(AData, Clone, Copy, Debug, PartialEq)]
#[repr(C, packed)]
#[arbor(index(name = "by_size", columns(size)))]
struct Header {
    kind:  u8,
    size:  u64,
    #[arbor(alias = "crc", skip_store_if = "is_zero", default)]
    sum:   u64,
    #[arbor(flatten)]
    place: Place,
    #[arbor(skip)]
    cache: u32,
}

/// Where a header stands, packed as well.
#[derive(AData, Clone, Copy, Debug, PartialEq)]
#[repr(Rust, packed(2))]
struct Place {
    side:   u8,
    offset: Option<u64>,
}

/// A header of a value of any type, which its definition says is `Copy`.
#[derive(AData, Clone, Copy, Debug, PartialEq)]
#[repr(Rust, packed)]
struct Framed<T: Copy> {
    kind:  u8,
    value: T,
}

#[test]
fn a_packed_struct_has_each_of_its_fields_copied_out() {
    let table = table_of(&Header {
        kind:  1,
        size:  2,
        sum:   0,
        place: Place {
            side:   3,
            offset: Some(4),
        },
        cache: 0,
    });

    let stored = object([
        ("kind", Value::Leaf(Scalar::U8(1))),
        ("offset", Value::Leaf(Scalar::U64(4))),
        ("side", Value::Leaf(Scalar::U8(3))),
        ("size", Value::Leaf(Scalar::U64(2))),
    ]);
    assert_eq!(table.read().unwrap().load_value("v").unwrap(), Some(stored));
    assert_eq!(indexes::<Header>(), ["by_size"]);

    edit::<Header>(&table, |header| header.sum_mut().set(&5).unwrap());
    assert_eq!(view::<Header>(&table).sum().get().unwrap(), 5);

    // Without a flattened field, the struct writes its blob on its own.
    table_of(&Framed {
        kind:  1,
        value: 2.5,
    });
}

/// The bounds of a value, whose functions depend on the type or on the constant that they are called on.
struct Limits<const N: i64>;

impl<const N: i64> Limits<N> {
    fn low() -> i64 {
        N
    }

    fn above(n: &i64) -> bool {
        *n > N
    }
}

/// Numbers stored `N` times what they are.
struct Times<const N: i64>;

impl<const N: i64> Times<N> {
    fn store<W: Writer>(n: &i64, writer: &W, at: &VPath) -> AdbResult<()> {
        (n * N).store(writer, at)
    }

    fn load<R: Reader>(reader: &R, at: &VPath) -> AdbResult<i64> {
        Ok(i64::load(reader, at)? / N)
    }
}

/// A gauge whose attributes give functions of generic types, whose arguments stand as in the name of a type,
/// or after a `::`, as an expression has them.
#[derive(AData, Debug, PartialEq)]
struct Gauge {
    #[arbor(default = "Limits<3>::low", skip_store_if = "Limits<9>::above")]
    level:  i64,
    #[arbor(with = "Times<10>")]
    tenths: i64,
    #[arbor(skip, default = "Vec<i64>::new")]
    seen:   Vec<i64>,
    #[arbor(skip, default = "Limits::<4>::low")]
    limit:  i64,
}

#[test]
fn an_attribute_gives_a_function_of_a_generic_type() {
    stored_as(
        &Gauge {
            level:  3,
            tenths: 5,
            seen:   Vec::new(),
            limit:  4,
        },
        object([("level", int(3)), ("tenths", int(50))]),
    );

    // Above 9, the level is left out, and loads with its default.
    let table = ArborDb::create_in_memory().unwrap().open_table("t").unwrap();
    let w = table.write().unwrap();
    let gauge = Gauge {
        level:  10,
        tenths: 0,
        seen:   vec![1],
        limit:  0,
    };

    w.store("v", &gauge).unwrap();
    assert_eq!(
        w.load::<Gauge>("v").unwrap(),
        Some(Gauge {
            level:  3,
            tenths: 0,
            seen:   Vec::new(),
            limit:  4,
        })
    );
}

/// A link between two types, neither of which may have a size.
#[derive(AData, Debug, PartialEq)]
#[arbor(bound = "")]
struct Link<From: ?Sized, To: ?Sized> {
    id:    i64,
    #[arbor(skip)]
    _from: PhantomData<From>,
    #[arbor(skip)]
    _to:   PhantomData<To>,
}

#[test]
fn several_parameters_have_no_size() {
    let table = table_of(&Link::<str, [u8]> {
        id:    1,
        _from: PhantomData,
        _to:   PhantomData,
    });

    assert_eq!(view::<Link<str, [u8]>>(&table).id().get().unwrap(), 1);
}

/// How many fields a wide struct has.
const WIDTH: usize = 2_000;

/// The bytes of the names of `WIDTH` fields, in their order: each is a number of four digits, then `last`.
const fn numbered(last: u8) -> [[u8; 5]; WIDTH] {
    let mut names = [[last; 5]; WIDTH];
    let mut index = 0;

    while index < WIDTH {
        let mut number = index;
        let mut digit = 4;

        while digit > 0 {
            digit -= 1;
            names[index][digit] = b'0' + (number % 10) as u8;
            number /= 10;
        }

        index += 1;
    }

    names
}

/// `bytes`, those of the names of `WIDTH` fields, as the names.
const fn named(bytes: &'static [[u8; 5]; WIDTH]) -> [&'static str; WIDTH] {
    let mut names = [""; WIDTH];
    let mut index = 0;

    while index < WIDTH {
        if let Ok(name) = str::from_utf8(&bytes[index]) {
            names[index] = name;
        }

        index += 1;
    }

    names
}

/// A struct with many fields, as the derive of one that flattens it sees it: by the names at which it stores them,
/// which end with `LAST`, and by those from which they load, which end with its capital.
/// It has none of the fields, which would only fill this file.
#[derive(Debug, PartialEq)]
struct Wide<const LAST: u8>;

impl<const LAST: u8> AData for Wide<LAST> {
    type Mut<'t> = <Place as AData>::Mut<'t>;
    type Ref<'t> = <Place as AData>::Ref<'t>;

    fn store<W: Writer>(&self, writer: &W, at: &VPath) -> AdbResult<()> {
        writer.ensure_container(at, false)
    }

    fn load<R: Reader>(_: &R, _: &VPath) -> AdbResult<Self> {
        Ok(Self)
    }
}

impl<const LAST: u8> AFlatten for Wide<LAST> {
    const NAMES: &'static FieldNames = &FieldNames::new(
        &named(&numbered(LAST)),
        &named(&numbered(LAST.to_ascii_uppercase())),
        &[],
    );
}

/// A struct that flattens two wide ones: the constants that check that their names are apart compare them all,
/// and the compiler refuses one that takes too many steps, as comparing each name of one with each of the other does.
#[derive(AData, Debug, PartialEq)]
struct Sides {
    #[arbor(flatten)]
    left:  Wide<b'l'>,
    #[arbor(flatten)]
    right: Wide<b'r'>,
}

#[test]
fn a_struct_flattens_wide_ones_side_by_side() {
    let names = <Sides as AFlatten>::NAMES;

    for name in ["0000l", "1999l", "0000r", "1999r"] {
        assert!(names.holds(name) && names.has_alias(&name.to_uppercase()), "{name}");
        assert!(!names.has_alias(name) && !names.holds(&name.to_uppercase()), "{name}");
    }

    stored_as(
        &Sides {
            left:  Wide,
            right: Wide,
        },
        object([]),
    );
}

#[test]
fn an_error_points_at_what_the_definition_gets_wrong() {
    let cases = trybuild::TestCases::new();

    cases.compile_fail("tests/ui/definitions/*.rs");
}
