//! A `load` ends, with a value or an error, whatever the value it reads.
//!
//! A type may lead back to itself at its own vnode, rather than at a child of it:
//! an untagged enum that holds itself bare in a newtype variant, a struct that flattens itself,
//! or either of them through a type stored as it.
//! Its `load` is then asked for the very value that it is loading, and would overflow the stack,
//! which ends the process: it fails there instead, and an untagged enum tries its next variant.
//!
//! So a value that no variant matches is an error, and one that a variant declared after the one that leads back
//! stores loads as that variant. A value of the variant that leads back loads as the value it holds,
//! which is stored just as it is: a struct variant, which names its field, tells the two apart.
//!
//! The recursion that goes down into the value, through a list, a map or a field, is told in `recursive_types.rs`.

#![cfg(feature = "derive")]

use arbordb::{
    access::{Reader, Writer},
    data::{AFlatten, AValue, Leaf, LeafMut, Scalar},
    path::VPath,
    AData,
    AdbError,
    AdbResult,
    ArborDb,
    Table,
    Value,
};

use std::{collections::BTreeMap, fmt::Debug};

/// A box around a `T`, written by hand, stored as the `T` is.
#[derive(Clone, Debug, PartialEq)]
struct Boxed<T>(Box<T>);

fn boxed<T>(value: T) -> Boxed<T> {
    Boxed(Box::new(value))
}

impl<T: AData> AData for Boxed<T> {
    type Mut<'t> = T::Mut<'t>;
    type Ref<'t> = T::Ref<'t>;

    fn store<W: Writer>(&self, writer: &W, at: &VPath) -> AdbResult<()> {
        self.0.store(writer, at)
    }

    // Through a copy of the path, as a type written by hand may: the vnode is the same one.
    fn load<R: Reader>(reader: &R, at: &VPath) -> AdbResult<Self> {
        Ok(boxed(T::load(reader, &at.clone())?))
    }
}

impl<T: AFlatten> AFlatten for Boxed<T> {}

/// A table whose file `v` holds `value`.
fn table_of<S: AData>(value: &S) -> Table {
    let table = ArborDb::create_in_memory().unwrap().open_table("t").unwrap();
    let w = table.write().unwrap();

    w.store("v", value).unwrap();
    w.commit().unwrap();

    table
}

/// What loads as a `T` from a value stored as `stored` is.
fn load_from<S: AData, T: AData>(stored: &S) -> AdbResult<T> {
    table_of(stored).read().unwrap().load("v").map(Option::unwrap)
}

/// Whether `value` loads back as it was stored.
#[track_caller]
fn assert_loads_back<T: AData + Debug + PartialEq>(value: T) {
    assert_eq!(load_from::<T, T>(&value).unwrap(), value);
}

/// Whether `stored` loads as no `T`, an untagged enum, by the error of an enum none of whose variants matches.
#[track_caller]
fn assert_no_variant<S: AData, T: AData + Debug>(stored: &S) {
    let error = load_from::<S, T>(stored).unwrap_err();

    assert!(
        matches!(&error, AdbError::Corrupt(message) if message == "no untagged variant matched at ''"),
        "{error}"
    );
}

/// An expression that holds another one bare, in a box, between two variants that hold a scalar.
#[derive(AData, Clone, Debug, PartialEq)]
#[arbor(untagged)]
enum Expr {
    Number(i64),
    Neg(Boxed<Expr>),
    Text(String),
}

/// The same, in an option, whose `None` is a `Null` leaf.
#[derive(AData, Debug, PartialEq)]
#[arbor(untagged)]
enum Optional {
    Number(i64),
    Neg(Option<Boxed<Optional>>),
    Text(String),
}

/// The same, in the first two variants, before any that ends.
#[derive(AData, Debug, PartialEq)]
#[arbor(untagged)]
enum First {
    Neg(Boxed<First>),
    Not(Boxed<First>),
    Number(i64),
}

#[test]
fn an_untagged_enum_that_holds_itself_bare_gives_up_the_variant_that_leads_back_to_it() {
    assert_no_variant::<_, Expr>(&true);
    assert_no_variant::<_, Optional>(&true);
    assert_no_variant::<_, First>(&true);

    // A value of a variant declared after the one that leads back loads as it was stored.
    assert_loads_back(Expr::Number(3));
    assert_loads_back(Expr::Text(String::from("x")));
    assert_loads_back(Optional::Neg(None));
    assert_loads_back(Optional::Text(String::from("x")));
    assert_loads_back(First::Number(3));

    // The variant that leads back stores what it holds, as it is, and so loads as it, however deep it stands.
    let twice = Expr::Neg(boxed(Expr::Neg(boxed(Expr::Text(String::from("x"))))));

    assert_eq!(load_from::<_, Expr>(&twice).unwrap(), Expr::Text(String::from("x")));
    assert_eq!(
        load_from::<_, Optional>(&Optional::Neg(Some(boxed(Optional::Number(3))))).unwrap(),
        Optional::Number(3)
    );
    assert_eq!(
        load_from::<_, First>(&First::Not(boxed(First::Number(3)))).unwrap(),
        First::Number(3)
    );
}

/// A report whose expressions stand below its root, where each is loaded on its own.
#[derive(AData, Debug, PartialEq)]
struct Report {
    exprs: Vec<Expr>,
    named: BTreeMap<String, Expr>,
}

#[test]
fn a_load_that_gave_up_a_variant_leaves_the_next_ones_as_they_were() {
    assert_loads_back(Report {
        exprs: vec![
            Expr::Text(String::from("a")),
            Expr::Number(1),
            Expr::Text(String::from("b")),
        ],
        named: BTreeMap::from([(String::from("c"), Expr::Text(String::from("d")))]),
    });

    let table = ArborDb::create_in_memory().unwrap().open_table("t").unwrap();
    let w = table.write().unwrap();
    let list = |last: Scalar| Value::List(vec![Value::Leaf(Scalar::Str(String::from("a"))), Value::Leaf(last)]);

    w.store_value("v", &list(Scalar::Bool(true))).unwrap();

    // The error names the vnode that no variant matches, each time that the value is loaded.
    for _ in 0..2 {
        let error = w.load::<Vec<Expr>>("v").unwrap_err().to_string();

        assert_eq!(error, "corrupted data: no untagged variant matched at '[1]'");
    }

    w.store_value("v", &list(Scalar::I64(2))).unwrap();
    assert_eq!(
        w.load::<Vec<Expr>>("v").unwrap().unwrap(),
        [Expr::Text(String::from("a")), Expr::Number(2)]
    );
}

/// An expression that holds a condition bare, which holds it bare in turn.
#[derive(AData, Debug, PartialEq)]
#[arbor(untagged)]
enum Term {
    Number(i64),
    If(Boxed<Condition>),
    Flag(bool),
}

/// The condition.
#[derive(AData, Debug, PartialEq)]
#[arbor(untagged)]
enum Condition {
    Text(String),
    Of(Boxed<Term>),
}

#[test]
fn two_untagged_enums_that_hold_each_other_bare_end_whichever_is_loaded() {
    assert_no_variant::<_, Term>(&1.5);
    assert_no_variant::<_, Condition>(&1.5);

    assert_loads_back(Term::Flag(true));
    assert_loads_back(Term::If(boxed(Condition::Text(String::from("x")))));
    assert_loads_back(Condition::Of(boxed(Term::Flag(true))));
}

/// An expression over any type, held in a type stored as it.
#[derive(AData, Clone, Debug, PartialEq)]
#[arbor(untagged)]
enum Generic<T: Clone> {
    Leaf(T),
    Neg(GenericBox<T>),
    Text(String),
}

/// A box stored as the expression that it holds.
#[derive(AData, Clone, Debug, PartialEq)]
#[arbor(from = "Generic<T>", into = "Generic<T>")]
struct GenericBox<T: Clone>(Box<Generic<T>>);

impl<T: Clone> From<Generic<T>> for GenericBox<T> {
    fn from(expr: Generic<T>) -> Self {
        Self(Box::new(expr))
    }
}

impl<T: Clone> From<GenericBox<T>> for Generic<T> {
    fn from(of: GenericBox<T>) -> Self {
        *of.0
    }
}

/// A level, by its number or by its name, which is stored as a level and holds none.
#[derive(AData, Clone, Debug, PartialEq)]
#[arbor(untagged)]
enum Level {
    Named(Name),
    Number(i64),
    Text(String),
}

/// The name of a level: only two of them have one.
#[derive(AData, Clone, Debug, PartialEq)]
#[arbor(try_from = "Level", into = "Level")]
enum Name {
    Low,
    High,
}

impl TryFrom<Level> for Name {
    type Error = String;

    fn try_from(level: Level) -> Result<Self, String> {
        match level {
            Level::Named(name) => Ok(name),
            Level::Number(0) => Ok(Self::Low),
            Level::Number(1) => Ok(Self::High),
            level => Err(format!("{level:?} has no name")),
        }
    }
}

impl From<Name> for Level {
    fn from(name: Name) -> Self {
        Self::Number(match name {
            Name::Low => 0,
            Name::High => 1,
        })
    }
}

#[test]
fn an_untagged_enum_held_in_a_type_stored_as_it_compiles_and_ends_generic_or_not() {
    assert_no_variant::<_, Generic<i64>>(&true);
    assert_no_variant::<_, GenericBox<i64>>(&true);
    assert_loads_back(Generic::<i64>::Text(String::from("x")));
    assert_loads_back(GenericBox(Box::new(Generic::Leaf(3_i64))));

    // The name is loaded through a level, which cannot load as a name in turn, and so loads as its number.
    assert_no_variant::<_, Level>(&true);
    assert_loads_back(Level::Text(String::from("x")));
    assert_loads_back(Name::High);
    assert_eq!(
        load_from::<_, Level>(&Level::Named(Name::High)).unwrap(),
        Level::Number(1)
    );

    let error = load_from::<_, Name>(&Level::Number(2)).unwrap_err();

    assert!(matches!(&error, AdbError::Conversion(_)), "{error}");
}

/// A level that functions of its own load, or that nothing does.
#[derive(AData, Clone, Debug, PartialEq)]
#[arbor(untagged)]
enum Custom {
    Number(i64),
    /// Its function loads the enum in turn.
    Again(#[arbor(load_with = "load_again")] CustomBox),
    Text(String),
    /// Nothing loads it: it takes any vnode.
    Never(#[arbor(skip_load)] CustomBox),
}

fn load_again<R: Reader>(reader: &R, at: &VPath) -> AdbResult<CustomBox> {
    CustomBox::load(reader, at)
}

/// A box stored as the level that it holds, a number unless it is given another.
#[derive(AData, Clone, Debug, PartialEq)]
#[arbor(from = "Custom", into = "Custom")]
struct CustomBox(Box<Custom>);

impl Default for CustomBox {
    fn default() -> Self {
        Self(Box::new(Custom::Number(0)))
    }
}

impl From<Custom> for CustomBox {
    fn from(level: Custom) -> Self {
        Self(Box::new(level))
    }
}

impl From<CustomBox> for Custom {
    fn from(of: CustomBox) -> Self {
        *of.0
    }
}

#[test]
fn an_element_that_a_function_of_its_own_loads_or_that_nothing_does_compiles_and_ends() {
    assert_loads_back(Custom::Text(String::from("x")));
    assert_eq!(
        load_from::<_, Custom>(&true).unwrap(),
        Custom::Never(CustomBox::default())
    );
}

/// A link that flattens the next one, without end: it has no value.
#[derive(AData, Debug)]
struct Link {
    name: String,
    #[arbor(flatten)]
    next: Boxed<Link>,
}

/// The next link, if there is one, which a type written by hand gives up where it fails to load.
#[derive(Debug, PartialEq)]
struct Next(Option<Box<Chain>>);

impl AData for Next {
    type Mut<'t> = LeafMut<'t, i64>;
    type Ref<'t> = Leaf<'t, i64>;

    fn store<W: Writer>(&self, writer: &W, at: &VPath) -> AdbResult<()> {
        self.0.as_ref().map_or(Ok(()), |next| next.store(writer, at))
    }

    fn load<R: Reader>(reader: &R, at: &VPath) -> AdbResult<Self> {
        Ok(Self(Chain::load(reader, at).ok().map(Box::new)))
    }
}

impl AFlatten for Next {}

/// A link that flattens the next one, where there is one.
#[derive(AData, Debug, PartialEq)]
struct Chain {
    name: String,
    #[arbor(flatten)]
    next: Next,
}

#[test]
fn a_struct_that_flattens_itself_fails_to_load_where_it_comes_back() {
    let named = BTreeMap::from([(String::from("name"), String::from("a"))]);
    let error = load_from::<_, Link>(&named).unwrap_err();

    assert!(matches!(&error, AdbError::CannotAccess(_)), "{error}");
    assert_eq!(
        error.to_string(),
        "impossible access: the load of `loads_that_come_back::Link` comes back to it at '', and would never end"
    );

    assert_loads_back(Chain {
        name: String::from("a"),
        next: Next(None),
    });
}

/// An event whose struct variant flattens the event itself, beside the tag.
#[derive(AData, Debug, PartialEq)]
#[arbor(tag = "kind")]
enum Internal {
    More {
        name: String,
        #[arbor(flatten)]
        of:   Boxed<Around<Internal>>,
    },
    End,
}

/// The same, untagged, then a variant that the first one hides from an enum that never gives it up.
#[derive(AData, Debug, PartialEq)]
#[arbor(untagged)]
enum Untagged {
    More {
        name: String,
        #[arbor(flatten)]
        of:   Boxed<Around<Untagged>>,
    },
    End {
        name: String,
    },
}

/// A `T`, which a type written by hand lets a struct flatten, whatever it is.
#[derive(Debug, PartialEq)]
struct Around<T>(T);

impl<T: AData> AData for Around<T> {
    type Mut<'t> = T::Mut<'t>;
    type Ref<'t> = T::Ref<'t>;

    fn store<W: Writer>(&self, writer: &W, at: &VPath) -> AdbResult<()> {
        self.0.store(writer, at)
    }

    fn load<R: Reader>(reader: &R, at: &VPath) -> AdbResult<Self> {
        T::load(reader, at).map(Self)
    }
}

impl<T: AData> AFlatten for Around<T> {}

#[test]
fn an_enum_whose_struct_variant_flattens_it_ends_where_the_variant_shares_its_vnode() {
    let more = BTreeMap::from([
        (String::from("kind"), String::from("More")),
        (String::from("name"), String::from("a")),
    ]);
    let error = load_from::<_, Internal>(&more).unwrap_err();

    assert!(matches!(&error, AdbError::CannotAccess(_)), "{error}");
    assert_loads_back(Internal::End);

    assert_no_variant::<_, Untagged>(&BTreeMap::from([(String::from("other"), 1_i64)]));
    assert_loads_back(Untagged::End {
        name: String::from("a"),
    });
}

/// A box with accessors of its own, by which a type may be stored as a box around itself.
struct Own<T>(Box<T>);

impl<T: AData> AData for Own<T> {
    type Mut<'t> = LeafMut<'t, i64>;
    type Ref<'t> = Leaf<'t, i64>;

    fn store<W: Writer>(&self, writer: &W, at: &VPath) -> AdbResult<()> {
        self.0.store(writer, at)
    }

    fn load<R: Reader>(reader: &R, at: &VPath) -> AdbResult<Self> {
        Ok(Self(Box::new(T::load(reader, at)?)))
    }
}

/// A type stored as a box around itself, and so as nothing: it can be neither stored nor loaded.
#[derive(AData, Clone, Debug)]
#[arbor(from = "Own<Itself>", into = "Own<Itself>")]
struct Itself;

impl From<Own<Itself>> for Itself {
    fn from(of: Own<Itself>) -> Self {
        *of.0
    }
}

impl From<Itself> for Own<Itself> {
    fn from(of: Itself) -> Self {
        Self(Box::new(of))
    }
}

#[test]
fn a_type_stored_as_a_box_around_itself_fails_to_load() {
    let error = load_from::<_, Itself>(&1_i64).unwrap_err();

    assert!(matches!(&error, AdbError::CannotAccess(_)), "{error}");
}

/// One value, or several: a type that may hold another instance of itself bare, which is no return to it.
#[derive(AData, Debug, PartialEq)]
#[arbor(untagged)]
enum OneOrMany<T> {
    One(Boxed<T>),
    Many(Vec<T>),
}

#[test]
fn an_untagged_enum_holds_another_instance_of_its_generic_type_bare() {
    // The inner enum loads from the vnode of the outer one, which is another type.
    assert_loads_back(OneOrMany::One(boxed(OneOrMany::One(boxed(1_i64)))));
    assert_loads_back(OneOrMany::One(boxed(OneOrMany::Many(vec![1_i64, 2]))));
    assert_no_variant::<_, OneOrMany<OneOrMany<i64>>>(&true);
}

/// A task ordered by its level, which a type stored as the level may hold: the column reads the scalar there.
#[derive(AData, Debug, PartialEq)]
#[arbor(index(name = "by_level", columns(level)))]
#[arbor(index(name = "by_name", columns(name)))]
#[arbor(index(name = "by_generic", columns(generic)))]
struct Task {
    level:   Level,
    name:    Name,
    generic: Generic<i64>,
}

#[test]
fn an_index_column_reads_an_enum_that_a_type_stored_as_it_holds_bare() {
    let task = |level, name, generic| Task {
        level: Level::Number(level),
        name,
        generic: Generic::Leaf(generic),
    };
    let (low, high) = (|| task(5, Name::Low, 1), || task(7, Name::High, 2));
    let table = ArborDb::create_in_memory().unwrap().open_table("tasks").unwrap();
    table.create_indexes::<Task>("*").unwrap();

    let w = table.write().unwrap();
    w.store("low", &low()).unwrap();
    w.store("high", &high()).unwrap();
    w.commit().unwrap();

    let find = |index: &str, value: i64| table.read().unwrap().find::<Task>(index, &[value.to_scalar()]).unwrap();

    // A name is stored as its number.
    assert_eq!(find("by_level", 7), [high()]);
    assert_eq!(find("by_name", 1), [high()]);
    assert_eq!(find("by_generic", 1), [low()]);
}
