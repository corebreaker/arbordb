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
//! A type may lead back to itself where nothing stands as well, one step further down each time:
//! an untagged enum whose variants hold structs that hold it in turn does, as the nodes of a formula do.
//! It tries each of them on a value of any other variant, where the struct finds nothing in place of the enum:
//! the enum would try the same ones again there, and no read would ever stop it.
//! So, where nothing stands, it tries none that may lead back to it.
//! A struct that holds itself, whatever its value, has no such choice, and has no value either:
//! its `load` fails there, once it is further down than any value goes.
//!
//! A type leads back to itself behind a pointer: one written by hand in most of these tests,
//! and those of the standard library, a `Box`, an `Rc`, an `Arc`, and a `Box` in a `Cow` or in a `Reverse`,
//! each in a test of its own.
//!
//! The recursion that goes down into the value, through a list, a map or a field, is told in `recursive_types.rs`.

#![cfg(feature = "derive")]

use std::{
    assert_matches,
    borrow::Cow,
    cmp::Reverse,
    collections::BTreeMap,
    fmt::Debug,
    ops::{Bound, Range, RangeFrom},
    rc::Rc,
    sync::Arc,
};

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

    assert_matches!(error, AdbError::VariantNotFound { path, tag: None, .. } if path.is_root());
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

    // The error names the vnode that no variant takes, each time that the value is loaded.
    for _ in 0..2 {
        let error = w.load::<Vec<Expr>>("v").unwrap_err().to_string();

        assert_eq!(error, "no variant takes the value at '[1]'");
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

    assert_matches!(error, AdbError::Conversion(_));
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

    assert_matches!(&error, AdbError::CannotAccess(_));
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

    assert_matches!(error, AdbError::CannotAccess(_));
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

    assert_matches!(error, AdbError::CannotAccess(_));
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

/// A formula, each node of which is a struct that holds formulas, in a box: they come before the variants that end.
#[derive(AData, Clone, Debug, PartialEq)]
#[arbor(untagged)]
enum Formula {
    Sum(Boxed<Sum>),
    Labelled(Boxed<Labelled>),
    Power(Boxed<Power>),
    Number(i64),
    Name(String),
}

/// A node that holds formulas alone.
#[derive(AData, Clone, Debug, PartialEq)]
struct Sum {
    left:  Formula,
    right: Formula,
}

/// A node that holds a formula, before a field that must be there.
#[derive(AData, Clone, Debug, PartialEq)]
struct Labelled {
    of:    Formula,
    label: String,
}

/// A node that holds a formula, after a field that may be missing.
#[derive(AData, Clone, Debug, PartialEq)]
struct Power {
    exponent: Option<i64>,
    base:     Formula,
}

fn sum(left: Formula, right: Formula) -> Formula {
    Formula::Sum(boxed(Sum {
        left,
        right,
    }))
}

fn labelled(of: Formula, label: &str) -> Formula {
    Formula::Labelled(boxed(Labelled {
        of,
        label: String::from(label),
    }))
}

fn power(base: Formula, exponent: Option<i64>) -> Formula {
    Formula::Power(boxed(Power {
        exponent,
        base,
    }))
}

/// An object whose fields hold the numbers of `fields`.
fn numbers<const N: usize>(fields: [(&str, i64); N]) -> BTreeMap<String, i64> {
    fields.map(|(name, n)| (String::from(name), n)).into()
}

#[test]
fn an_untagged_enum_loads_a_value_through_structs_that_hold_it_in_turn() {
    let (number, name) = (Formula::Number, |name: &str| Formula::Name(String::from(name)));

    // A leaf is tried as each node first, and none of them finds a formula in it.
    assert_loads_back(number(1));
    assert_loads_back(name("x"));

    // A node is tried as each of those before it.
    assert_loads_back(sum(number(1), name("x")));
    assert_loads_back(labelled(number(1), "one"));
    assert_loads_back(power(name("x"), Some(2)));
    assert_loads_back(power(name("x"), None));
    assert_loads_back(sum(
        labelled(sum(number(1), number(2)), "three"),
        power(sum(name("x"), number(4)), Some(5)),
    ));

    // The deepest formula that a value holds: each node stands one step below the one before it.
    let deepest = (0..128).fold(number(0), |formula, step| match step % 3 {
        0 => sum(number(1), formula),
        1 => labelled(formula, "label"),
        _ => power(formula, None),
    });
    assert_loads_back(deepest);
}

#[test]
fn an_untagged_enum_ends_where_a_struct_that_holds_it_lacks_it() {
    assert_no_variant::<_, Formula>(&numbers([]));
    assert_no_variant::<_, Formula>(&numbers([("left", 1)]));
    assert_no_variant::<_, Formula>(&numbers([("exponent", 1)]));
    assert_no_variant::<_, Formula>(&true);
    assert_no_variant::<_, Formula>(&vec![1_i64]);

    // Asked for alone, the struct tells of what it lacks.
    let refused = |value: &BTreeMap<String, i64>| load_from::<_, Sum>(value).unwrap_err().to_string();

    assert_eq!(refused(&numbers([])), "path not found: left");
    assert_eq!(refused(&numbers([("left", 1)])), "path not found: right");
}

/// Declares the untagged enum of nodes, each of which holds two values of the enum, and nothing else.
macro_rules! nodes {
    ($($node:ident { $left:ident, $right:ident })*) => {
        /// An enum of many nodes, tried in turn before the variant that ends.
        #[derive(AData, Clone, Debug, PartialEq)]
        #[arbor(untagged)]
        enum Node {
            $($node(Boxed<$node>),)*
            Leaf(i64),
        }

        $(
            #[derive(AData, Clone, Debug, PartialEq)]
            struct $node {
                $left:  Node,
                $right: Node,
            }
        )*
    };
}

nodes! {
    N0 { a0, b0 }
    N1 { a1, b1 }
    N2 { a2, b2 }
    N3 { a3, b3 }
    N4 { a4, b4 }
    N5 { a5, b5 }
    N6 { a6, b6 }
    N7 { a7, b7 }
    N8 { a8, b8 }
    N9 { a9, b9 }
    N10 { a10, b10 }
    N11 { a11, b11 }
}

#[test]
fn an_untagged_enum_of_many_nodes_does_not_try_each_of_them_in_each_other_where_nothing_stands() {
    // A load that tried each of them once within each other would make more than a billion attempts.
    assert_loads_back(Node::Leaf(1));
    assert_loads_back((0..50).fold(Node::Leaf(1), |a11, _| {
        Node::N11(boxed(N11 {
            a11,
            b11: Node::Leaf(2),
        }))
    }));
    assert_no_variant::<_, Node>(&numbers([("a11", 1)]));
}

/// A filter that holds others through types stored as another one: the derive writes each `load` that leads back to it.
#[derive(AData, Clone, Debug, PartialEq)]
#[arbor(untagged)]
enum Filter {
    Not(Not),
    Except(Except),
    Field(String),
}

/// A struct that holds a type stored as the enum.
#[derive(AData, Clone, Debug, PartialEq)]
struct Except {
    except: BoxedFilter,
}

/// A filter, in a box stored as the filter is.
#[derive(AData, Clone, Debug, PartialEq)]
#[arbor(from = "Filter", into = "Filter")]
struct BoxedFilter(Box<Filter>);

impl From<Filter> for BoxedFilter {
    fn from(filter: Filter) -> Self {
        Self(Box::new(filter))
    }
}

impl From<BoxedFilter> for Filter {
    fn from(filter: BoxedFilter) -> Self {
        *filter.0
    }
}

/// The negation of a filter, stored as a struct that holds the enum.
#[derive(AData, Clone, Debug, PartialEq)]
#[arbor(from = "StoredNot", into = "StoredNot")]
struct Not(Box<Filter>);

/// The negation of a filter, as it is stored.
#[derive(AData, Clone, Debug, PartialEq)]
struct StoredNot {
    not: Filter,
}

impl From<StoredNot> for Not {
    fn from(stored: StoredNot) -> Self {
        Self(Box::new(stored.not))
    }
}

impl From<Not> for StoredNot {
    fn from(not: Not) -> Self {
        Self {
            not: *not.0,
        }
    }
}

/// Stores what a box holds, as it is: with [`load_boxed`], a field needs no type of its own around the box.
#[expect(clippy::borrowed_box, reason = "the derive passes the field as it is, a box")]
fn store_boxed<T: AData, W: Writer>(value: &Box<T>, writer: &W, at: &VPath) -> AdbResult<()> {
    T::store(value, writer, at)
}

/// Loads what a box holds.
fn load_boxed<T: AData, R: Reader>(reader: &R, at: &VPath) -> AdbResult<Box<T>> {
    T::load(reader, at).map(Box::new)
}

/// A tree of values of `T`, whose forks two functions of its own store and load.
#[derive(AData, Clone, Debug, PartialEq)]
#[arbor(untagged)]
enum Tree<T> {
    Fork(#[arbor(store_with = "store_boxed", load_with = "load_boxed")] Box<Fork<T>>),
    Leaf(T),
}

/// Two trees.
#[derive(AData, Clone, Debug, PartialEq)]
struct Fork<T> {
    left:  Tree<T>,
    right: Tree<T>,
}

/// A statement, which holds operands, each of which may hold a statement: two enums lead back to each other.
#[derive(AData, Clone, Debug, PartialEq)]
#[arbor(untagged)]
enum Statement {
    When(Boxed<When>),
    Value(Operand),
}

/// A statement that depends on an operand.
#[derive(AData, Clone, Debug, PartialEq)]
struct When {
    test: Operand,
    then: Statement,
}

/// An operand, which a block of its own may give.
#[derive(AData, Clone, Debug, PartialEq)]
#[arbor(untagged)]
enum Operand {
    Block(Boxed<Block>),
    Number(i64),
}

/// A block, which a struct that flattens it stores as its own fields.
#[derive(AData, Clone, Debug, PartialEq)]
struct Block {
    #[arbor(flatten)]
    of: Boxed<Body>,
}

/// The statement of a block.
#[derive(AData, Clone, Debug, PartialEq)]
struct Body {
    body: Statement,
}

#[test]
fn an_untagged_enum_ends_whatever_leads_back_to_it_where_nothing_stands() {
    // A type stored as another one, which is the enum or a struct that holds it.
    let field = || Filter::Field(String::from("name"));
    let not = |filter| Filter::Not(Not(Box::new(filter)));
    let except = |filter: Filter| {
        Filter::Except(Except {
            except: filter.into(),
        })
    };

    assert_loads_back(field());
    assert_loads_back(not(except(not(except(field())))));
    assert_no_variant::<_, Filter>(&numbers([]));
    assert_no_variant::<_, Filter>(&numbers([("not", 1)]));
    assert_no_variant::<_, Filter>(&numbers([("except", 1)]));

    // A function, in a generic enum.
    let fork = |left, right| {
        Tree::Fork(Box::new(Fork {
            left,
            right,
        }))
    };

    assert_loads_back(Tree::Leaf(1_i64));
    assert_loads_back(fork(Tree::Leaf(1_i64), fork(Tree::Leaf(2), Tree::Leaf(3))));
    assert_no_variant::<_, Tree<i64>>(&numbers([("left", 1)]));
    assert_no_variant::<_, Tree<i64>>(&true);

    // Another enum, through a flattened struct.
    let block = |body| {
        Operand::Block(boxed(Block {
            of: boxed(Body {
                body,
            }),
        }))
    };
    let when = |test, then| {
        Statement::When(boxed(When {
            test,
            then,
        }))
    };

    assert_loads_back(Operand::Number(1));
    assert_loads_back(Statement::Value(Operand::Number(1)));
    assert_loads_back(when(
        Operand::Number(1),
        Statement::Value(block(Statement::Value(Operand::Number(2)))),
    ));
    assert_no_variant::<_, Statement>(&numbers([("test", 1)]));
    assert_no_variant::<_, Operand>(&numbers([]));
}

/// A number, or what goes from one value of this type to another, or on from one.
#[derive(AData, Clone, Debug, PartialEq)]
#[arbor(untagged)]
enum Span {
    Within(Boxed<Range<Span>>),
    Since(Boxed<RangeFrom<Span>>),
    At(i64),
}

#[test]
fn an_untagged_enum_ends_where_a_range_that_holds_it_lacks_a_bound() {
    let within = |start, end| Span::Within(boxed(start..end));
    let since = |start| Span::Since(boxed(start..));

    assert_loads_back(Span::At(1));
    assert_loads_back(within(Span::At(1), since(within(Span::At(2), Span::At(3)))));
    assert_loads_back((0..128).fold(Span::At(1), |span, _| since(span)));
    assert_no_variant::<_, Span>(&numbers([]));
    assert_no_variant::<_, Span>(&numbers([("end", 1)]));
    assert_no_variant::<_, Span>(&true);
}

/// A number, or how a trial of one went, or a bound of one.
#[derive(AData, Clone, Debug, PartialEq)]
#[arbor(untagged)]
enum Trial {
    Went(Result<Boxed<Trial>, Boxed<Trial>>),
    Upto(Bound<Boxed<Trial>>),
    At(i64),
}

#[test]
fn an_untagged_enum_ends_where_no_name_tells_the_variant_of_a_result_or_of_a_bound_that_holds_it() {
    let went = |trial, right| {
        Trial::Went(match right {
            true => Ok(boxed(trial)),
            false => Err(boxed(trial)),
        })
    };
    let upto = |trial| Trial::Upto(Bound::Included(boxed(trial)));

    assert_loads_back(Trial::At(1));
    assert_loads_back(Trial::Upto(Bound::Unbounded));
    assert_loads_back(went(upto(went(Trial::At(1), true)), false));
    assert_loads_back((0..128).fold(Trial::At(1), |trial, step| went(trial, step % 2 == 0)));
    assert_no_variant::<_, Trial>(&numbers([]));
    assert_no_variant::<_, Trial>(&numbers([("ok", 1)]));
    assert_no_variant::<_, Trial>(&BTreeMap::from([(String::from("Ok"), numbers([]))]));
    assert_no_variant::<_, Trial>(&true);
}

/// A struct that holds itself, whatever its value, and so has none.
#[derive(AData, Debug)]
struct Ring {
    next: Boxed<Ring>,
}

/// A type written by hand that holds itself at the bounds of a range, and so has no value either.
#[derive(Debug)]
struct Endless(Box<Range<Endless>>);

impl AData for Endless {
    type Mut<'t> = LeafMut<'t, i64>;
    type Ref<'t> = Leaf<'t, i64>;

    fn store<W: Writer>(&self, writer: &W, at: &VPath) -> AdbResult<()> {
        self.0.store(writer, at)
    }

    fn load<R: Reader>(reader: &R, at: &VPath) -> AdbResult<Self> {
        Range::load(reader, at).map(|range| Self(Box::new(range)))
    }
}

/// The same, with a field that must be there after it.
#[derive(AData, Debug)]
struct NamedRing {
    next: Boxed<NamedRing>,
    #[expect(dead_code, reason = "no value has one")]
    name: String,
}

/// A choice between a number and a struct that holds another choice, written by hand,
/// which loads the struct where it finds no number, without a look at what stands there.
#[derive(Debug, PartialEq)]
enum Choice {
    Number(i64),
    Chosen(Box<Chosen>),
}

/// A struct that holds a choice.
#[derive(AData, Debug, PartialEq)]
struct Chosen {
    choice: Choice,
}

impl AData for Choice {
    type Mut<'t> = LeafMut<'t, i64>;
    type Ref<'t> = Leaf<'t, i64>;

    fn store<W: Writer>(&self, writer: &W, at: &VPath) -> AdbResult<()> {
        match self {
            Self::Number(n) => n.store(writer, at),
            Self::Chosen(chosen) => chosen.store(writer, at),
        }
    }

    fn load<R: Reader>(reader: &R, at: &VPath) -> AdbResult<Self> {
        if let Some(Scalar::I64(n)) = reader.scalar_at(at)? {
            return Ok(Self::Number(n));
        }

        Chosen::load(reader, at).map(|chosen| Self::Chosen(Box::new(chosen)))
    }
}

#[test]
fn a_struct_that_leads_back_to_itself_where_nothing_stands_fails_to_load() {
    let endless = |name: &str, error: AdbError| {
        let error = error.to_string();

        assert!(
            error.starts_with("impossible access: the load of `")
                && error.contains(&format!("{name}` leads back to it")),
            "{error}"
        );
    };

    endless("Ring", load_from::<_, Ring>(&numbers([])).unwrap_err());
    endless("NamedRing", load_from::<_, NamedRing>(&numbers([])).unwrap_err());
    endless("NamedRing", load_from::<_, NamedRing>(&1_i64).unwrap_err());
    endless("Chosen", load_from::<_, Choice>(&numbers([])).unwrap_err());
    endless("Endless>", load_from::<_, Endless>(&numbers([])).unwrap_err());

    // A value that ends does so before, the deepest one included.
    let chosen = |choice| {
        Choice::Chosen(Box::new(Chosen {
            choice,
        }))
    };

    assert_loads_back(Choice::Number(1));
    assert_loads_back((0..128).fold(Choice::Number(1), |choice, _| chosen(choice)));
}

/// A box in a `Cow`, which tells of its `load` what the box does.
type InCow<T> = Cow<'static, Box<T>>;

fn in_cow<T: Clone>(value: T) -> InCow<T> {
    Cow::Owned(Box::new(value))
}

/// A box in a `Reverse`, which tells of its `load` what the box does too.
type InReverse<T> = Reverse<Box<T>>;

fn in_reverse<T>(value: T) -> InReverse<T> {
    Reverse(Box::new(value))
}

/// Declares, for each `$pointer` of the standard library, which `$new` makes,
/// the types above that lead back to themselves behind one, in a test which asserts that the `load` of each ends.
macro_rules! behind_pointers {
    ($($pointer:ident, $new:path => $test:ident,)*) => {$(
        #[test]
        fn $test() {
            /// An expression that holds another one bare.
            #[derive(AData, Clone, Debug, PartialEq)]
            #[arbor(untagged)]
            enum Expr {
                Number(i64),
                Neg($pointer<Expr>),
                Maybe($pointer<Option<$pointer<Expr>>>),
                Text(String),
            }

            assert_no_variant::<_, Expr>(&true);
            assert_loads_back(Expr::Text(String::from("x")));
            assert_eq!(
                load_from::<_, Expr>(&Expr::Neg($new(Expr::Text(String::from("x"))))).unwrap(),
                Expr::Text(String::from("x"))
            );

            // Where nothing stands, a pointer to an option holds `None`: it leads back to nothing there.
            assert_loads_back(Expr::Maybe($new(None)));

            /// A formula, whose nodes come before the variant that ends.
            #[derive(AData, Clone, Debug, PartialEq)]
            #[arbor(untagged)]
            enum Formula {
                Sum($pointer<Sum>),
                Power { exponent: Option<i64>, base: $pointer<Formula> },
                Number(i64),
            }

            /// Two formulas, one of which stands behind a pointer of its own.
            #[derive(AData, Clone, Debug, PartialEq)]
            struct Sum {
                left:  Formula,
                right: $pointer<Formula>,
            }

            let sum = |left, right| {
                Formula::Sum($new(Sum {
                    left,
                    right: $new(right),
                }))
            };
            let power = |base| Formula::Power {
                exponent: Some(2),
                base:     $new(base),
            };

            assert_loads_back(sum(power(Formula::Number(1)), sum(Formula::Number(2), Formula::Number(3))));
            assert_loads_back((0..128).fold(Formula::Number(0), |formula, _| power(formula)));
            assert_no_variant::<_, Formula>(&numbers([]));
            assert_no_variant::<_, Formula>(&numbers([("left", 1)]));
            assert_no_variant::<_, Formula>(&numbers([("exponent", 1)]));
            assert_no_variant::<_, Formula>(&true);

            /// A struct that holds itself, whatever its value, and so has none.
            #[derive(AData, Clone, Debug)]
            struct Ring {
                next: $pointer<Ring>,
            }

            assert_matches!(
                load_from::<_, Ring>(&numbers([])),
                Err(AdbError::CannotAccess(error)) if error.contains("Ring` leads back to it")
            );
        }
    )*};
}

behind_pointers! {
    Box, Box::new => a_type_that_leads_back_to_itself_behind_a_box_ends,
    Rc, Rc::new => a_type_that_leads_back_to_itself_behind_an_rc_ends,
    Arc, Arc::new => a_type_that_leads_back_to_itself_behind_an_arc_ends,
    InCow, in_cow => a_type_that_leads_back_to_itself_behind_a_box_in_a_cow_ends,
    InReverse, in_reverse => a_type_that_leads_back_to_itself_behind_a_box_in_a_reverse_ends,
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
