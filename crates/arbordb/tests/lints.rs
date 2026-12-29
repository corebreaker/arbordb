//! `#[derive(AData)]` reports nothing in the crate of its user about the code that it writes,
//! as the derives of the standard library do.
//!
//! That code names the type that it is written for, which may be deprecated,
//! makes names of its own out of those of the definition (`type_` has the getter `type__mut`),
//! adds public types and methods beside a public type,
//! and holds in its turn what the definition holds, on which the definition may allow a lint.
//!
//! The compiler checks each case as it builds this file: the types stand under a level that fails it.
//! That level is `forbid` wherever the definition itself allows nothing:
//! an `#[allow(...)]` that the derive wrote would fail to compile there.

#![cfg(feature = "derive")]
#![deny(clippy::type_complexity, deprecated, nonstandard_style, unused)]

use std::fmt::Debug;

use arbordb::{AData, ArborDb, Table};

/// A table whose file `v` holds `value`, which loads back from it.
#[track_caller]
fn table_of<T: AData + Debug + PartialEq>(value: &T) -> Table {
    let db = ArborDb::create_in_memory().unwrap();
    let table = db.open_table("t").unwrap();
    let w = table.write().unwrap();

    w.store("v", value).unwrap();
    assert_eq!(w.load::<T>("v").unwrap().as_ref(), Some(value));
    w.commit().unwrap();

    table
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

/// Types marked `#[deprecated]`, one per shape that the derive takes:
/// each is deprecated for its users, not for its own definition.
#[forbid(deprecated)]
mod deprecated {
    use arbordb::AData;

    #[derive(AData, Debug, PartialEq)]
    pub struct Audit {
        pub author: String,
    }

    #[deprecated]
    #[derive(AData, Debug, PartialEq)]
    pub struct Plain {
        pub id: i64,
    }

    #[deprecated]
    #[derive(AData, Debug, PartialEq)]
    #[arbor(index(name = "by_id", columns(id, audit.author)))]
    pub struct Generic<T> {
        pub id:    T,
        #[arbor(flatten)]
        pub audit: Audit,
    }

    #[deprecated]
    #[derive(AData, Debug, PartialEq)]
    #[arbor(index(name = "by_id", columns(id, audit.author)))]
    pub struct Indexed {
        pub id:    i64,
        #[arbor(flatten)]
        pub audit: Audit,
    }

    #[deprecated]
    #[derive(AData, Debug, PartialEq)]
    pub enum External {
        One,
        Two(i64),
        Three { id: i64 },
    }

    #[deprecated]
    #[derive(AData, Debug, PartialEq)]
    #[arbor(tag = "kind")]
    pub enum Internal<T> {
        One,
        Two(T),
        Three {
            id:    T,
            #[arbor(flatten)]
            audit: Audit,
        },
    }

    #[deprecated]
    #[derive(AData, Debug, PartialEq)]
    #[arbor(tag = "kind", content = "of")]
    pub enum Adjacent {
        Two(i64),
        #[arbor(other)]
        One,
    }

    #[deprecated]
    #[derive(AData, Debug, PartialEq)]
    #[arbor(untagged)]
    pub enum Untagged {
        One,
        Two(i64),
        Three { id: i64 },
        Four(i64, i64),
    }

    #[deprecated]
    #[derive(AData, Clone, Copy, Debug, PartialEq)]
    #[arbor(from = "i64", into = "i64")]
    pub struct Delegated(pub i64);

    #[deprecated]
    #[derive(AData, Clone, Copy, Debug, PartialEq)]
    #[arbor(try_from = "i64", into = "i64")]
    pub struct Checked(pub i64);
}

/// The conversions of the types that are stored as another one, which their author writes, and lets name them.
#[allow(deprecated)]
mod conversions {
    use super::deprecated::{Checked, Delegated};

    impl From<i64> for Delegated {
        fn from(id: i64) -> Self {
            Self(id)
        }
    }

    impl From<Delegated> for i64 {
        fn from(value: Delegated) -> Self {
            value.0
        }
    }

    impl TryFrom<i64> for Checked {
        type Error = String;

        fn try_from(id: i64) -> Result<Self, String> {
            Ok(Self(id))
        }
    }

    impl From<Checked> for i64 {
        fn from(value: Checked) -> Self {
            value.0
        }
    }
}

#[test]
#[allow(deprecated)]
fn a_deprecated_struct_is_reported_to_its_users_alone() {
    use deprecated::{Audit, Generic, Indexed, Plain};

    let audit = || Audit {
        author: String::from("ann"),
    };

    let table = table_of(&Plain {
        id: 1,
    });

    edit::<Plain>(&table, |plain| plain.id_mut().set(&2).unwrap());
    assert_eq!(view::<Plain>(&table).id().get().unwrap(), 2);

    let table = table_of(&Generic {
        id:    1_i64,
        audit: audit(),
    });

    table.create_indexes::<Generic<i64>>("*").unwrap();
    assert_eq!(view::<Generic<i64>>(&table).audit().author().get().unwrap(), "ann");

    let table = table_of(&Indexed {
        id:    1,
        audit: audit(),
    });

    table.create_indexes::<Indexed>("*").unwrap();
    assert_eq!(view::<Indexed>(&table).id().get().unwrap(), 1);
}

#[test]
#[allow(deprecated)]
fn a_deprecated_enum_is_reported_to_its_users_alone() {
    use deprecated::{Adjacent, Audit, External, Internal, Untagged};

    for value in [
        External::One,
        External::Two(2),
        External::Three {
            id: 3,
        },
    ] {
        table_of(&value);
    }

    for value in [
        Internal::One,
        Internal::Two(2_i64),
        Internal::Three {
            id:    3,
            audit: Audit {
                author: String::from("ann"),
            },
        },
    ] {
        table_of(&value);
    }

    for value in [Adjacent::One, Adjacent::Two(2)] {
        table_of(&value);
    }

    for value in [
        Untagged::One,
        Untagged::Two(2),
        Untagged::Three {
            id: 3,
        },
        Untagged::Four(4, 5),
    ] {
        table_of(&value);
    }

    let table = table_of(&External::Two(2));
    assert_eq!(view::<External>(&table).variant().unwrap(), "Two");
}

#[test]
#[allow(deprecated)]
fn a_deprecated_type_stored_as_another_one_is_reported_to_its_users_alone() {
    use deprecated::{Checked, Delegated};

    assert_eq!(view::<Delegated>(&table_of(&Delegated(1))).get().unwrap(), 1);
    assert_eq!(view::<Checked>(&table_of(&Checked(1))).get().unwrap(), 1);
}

/// Deprecated types whose definitions name them again, which the compiler does not report there:
/// by their names, by a whole path, as `Self`, in a bound, and in the path that an attribute gives.
#[forbid(deprecated)]
mod recursive {
    use arbordb::AData;

    /// A type that belongs to a `T`.
    pub trait PartOf<T> {}

    #[deprecated]
    #[derive(AData, Debug, PartialEq)]
    #[arbor(bound = "T: AData + PartOf<Tree<T>> + PartOf<Self>")]
    pub struct Tree<T> {
        pub id:     T,
        #[arbor(default = "super::size_of_one::<Tree<T>>")]
        pub size:   i64,
        pub named:  Vec<Tree<T>>,
        pub whole:  Vec<crate::recursive::Tree<T>>,
        pub selves: Vec<Self>,
    }

    #[deprecated]
    #[derive(AData, Debug, PartialEq)]
    #[arbor(untagged)]
    pub enum Forest {
        Named(Vec<Forest>),
        Whole { trees: Vec<crate::recursive::Forest> },
        Selves(Vec<Self>, i64),
    }
}

impl<T> recursive::PartOf<T> for i64 {}

/// The default of a field, which depends on the type that holds it.
fn size_of_one<T>() -> i64 {
    i64::try_from(size_of::<T>()).unwrap()
}

#[test]
#[allow(deprecated)]
fn a_deprecated_type_may_name_itself() {
    use recursive::{Forest, Tree};

    let leaf = |number: i64| Tree {
        id:     number,
        size:   0,
        named:  Vec::new(),
        whole:  Vec::new(),
        selves: Vec::new(),
    };
    let table = table_of(&Tree {
        id:     1_i64,
        size:   3,
        named:  vec![leaf(2)],
        whole:  vec![leaf(3)],
        selves: vec![leaf(4)],
    });

    let selves = view::<Tree<i64>>(&table).selves();
    assert_eq!(selves.get(0).unwrap().unwrap().id().get().unwrap(), 4);

    table_of(&Forest::Whole {
        trees: vec![Forest::Named(Vec::new()), Forest::Selves(Vec::new(), 1)],
    });
}

/// Definitions that a macro of this crate writes: the names of their fields and variants, deprecated with their type,
/// or on their own, are then neither those of a user, nor those of the derive.
macro_rules! define {
    ($record:ident, $choice:ident) => {
        #[deprecated]
        #[derive(AData, Debug, PartialEq)]
        pub struct $record {
            pub id:    i64,
            pub other: Vec<Self>,
        }

        #[derive(AData, Debug, PartialEq)]
        pub enum $choice {
            New {
                id:  i64,
                #[deprecated]
                old: i64,
            },
            #[deprecated]
            Old(i64),
        }
    };
}

#[forbid(deprecated)]
mod by_macro {
    use arbordb::AData;

    define!(Record, Choice);
}

#[test]
#[allow(deprecated)]
fn a_deprecated_type_that_a_macro_defines_is_reported_to_its_users_alone() {
    use by_macro::{Choice, Record};

    table_of(&Record {
        id:    1,
        other: Vec::new(),
    });

    for value in [
        Choice::New {
            id:  1,
            old: 2,
        },
        Choice::Old(3),
    ] {
        table_of(&value);
    }
}

/// Definitions whose names break no lint, but out of which the derive makes names that would:
/// a getter `type__mut`, an accessor `ArborKind_Mut`.
#[forbid(non_camel_case_types, non_snake_case)]
mod names {
    use arbordb::AData;

    #[derive(AData, Debug, PartialEq)]
    pub struct Node_ {
        pub type_: i64,
        pub _hint: i64,
    }

    #[derive(AData, Debug, PartialEq)]
    pub enum Kind_ {
        One,
    }
}

#[test]
fn a_name_that_the_derive_makes_is_not_reported() {
    use names::{Kind_, Node_};

    let table = table_of(&Node_ {
        type_: 1,
        _hint: 2,
    });

    edit::<Node_>(&table, |node| node.type__mut().set(&3).unwrap());
    assert_eq!(view::<Node_>(&table).type_().get().unwrap(), 3);
    assert_eq!(view::<Node_>(&table)._hint().get().unwrap(), 2);

    let table = table_of(&Kind_::One);
    assert_eq!(view::<Kind_>(&table).variant().unwrap(), "One");
}

/// Public types that document all that they hold: the derive documents what it adds beside them.
#[forbid(missing_docs)]
pub mod documented {
    use arbordb::AData;

    /// A user.
    #[derive(AData, Debug, PartialEq)]
    pub struct User {
        /// The name of the user.
        pub name: String,
    }

    /// A role.
    #[derive(AData, Debug, PartialEq)]
    pub enum Role {
        /// The role of a reader.
        Reader,
    }
}

#[test]
fn the_types_and_the_methods_that_the_derive_adds_are_documented() {
    use documented::{Role, User};

    let table = table_of(&User {
        name: String::from("ann"),
    });

    assert_eq!(view::<User>(&table).name().get().unwrap(), "ann");
    assert_eq!(view::<Role>(&table_of(&Role::Reader)).variant().unwrap(), "Reader");
}

/// Private types whose accessors and descriptors nothing uses.
#[forbid(dead_code)]
mod unused_accessors {
    use arbordb::AData;

    #[derive(AData, Debug, PartialEq)]
    struct Point {
        x: i64,
        y: i64,
    }

    #[derive(AData, Debug, PartialEq)]
    enum Shape {
        Empty,
        Dot(Point),
    }

    #[test]
    fn an_accessor_that_nothing_uses_is_not_reported() {
        super::table_of(&Shape::Empty);
        super::table_of(&Shape::Dot(Point {
            x: 1,
            y: 2,
        }));
    }
}

/// Definitions that hold a value of a type that has none, in each place that a value takes:
/// the compiler tells the code that nothing reaches there, but not that of the derive.
#[forbid(unused)]
mod uninhabited {
    use arbordb::AData;

    #[derive(AData, Debug, PartialEq)]
    pub enum Never {}

    #[derive(AData, Debug, PartialEq)]
    pub struct Record {
        pub never: Never,
        pub id:    i64,
    }

    #[derive(AData, Debug, PartialEq)]
    pub enum Choice {
        Newtype(Never),
        Pair(Never, i64),
        Named { never: Never, id: i64 },
        Id(i64),
    }

    #[derive(AData, Debug, PartialEq)]
    #[arbor(untagged)]
    pub enum Bare {
        Newtype(Never),
        Pair(Never, i64),
        Named { never: Never, id: i64 },
        Id(i64),
    }

    #[derive(AData, Debug, PartialEq)]
    pub struct NeverRecord {
        pub never: !,
        pub id:    i64,
    }

    #[derive(AData, Debug, PartialEq)]
    pub enum NeverChoice {
        Newtype(!),
        Pair(!, i64),
        Named { never: !, id: i64 },
        Id(i64),
    }

    #[derive(AData, Debug, PartialEq)]
    #[arbor(untagged)]
    pub enum NeverBare {
        Newtype(!),
        Pair(!, i64),
        Named { never: !, id: i64 },
        Id(i64),
    }

    /// A user, whose name has a default that never returns.
    #[derive(AData, Debug, PartialEq)]
    pub struct User {
        #[arbor(alias = "login", default = "super::required")]
        pub name: String,
    }
}

/// The default of a field that no value may miss.
fn required() -> ! {
    panic!("a value misses a field")
}

#[test]
fn the_code_that_no_value_reaches_is_not_reported() {
    use uninhabited::{Bare, Choice, NeverBare, NeverChoice, NeverRecord, Record, User};

    table_of(&Choice::Id(1));
    table_of(&Bare::Id(1));
    table_of(&NeverChoice::Id(1));
    table_of(&NeverBare::Id(1));

    let table = table_of(&User {
        name: String::from("ann"),
    });

    assert!(table.read().unwrap().load::<Record>("v").is_err());
    assert!(table.read().unwrap().load::<NeverRecord>("v").is_err());
}

#[test]
#[should_panic(expected = "a value misses a field")]
fn a_default_that_never_returns_ends_the_load() {
    let table = table_of(&uninhabited::Choice::Id(1));

    let _ = table.read().unwrap().load::<uninhabited::User>("v");
}

/// Definitions that allow a lint on what they hold, which the code of the derive holds in its turn.
mod allowed {
    use std::collections::BTreeMap;

    use arbordb::AData;

    #[allow(deprecated)]
    use super::retired::{self, Old};

    #[allow(deprecated)]
    #[derive(AData, Debug, PartialEq)]
    pub struct OnType<T> {
        pub id:   T,
        #[arbor(flatten)]
        pub old:  Old,
        #[arbor(default = "retired::one", skip_store_if = "retired::is_one")]
        pub rank: i64,
    }

    #[derive(AData, Debug, PartialEq)]
    pub struct OnField {
        #[expect(deprecated, reason = "still read")]
        pub old:   Old,
        #[allow(deprecated)]
        pub older: Vec<Old>,
        #[allow(deprecated)]
        pub first: Option<Old>,
    }

    #[derive(AData, Debug, PartialEq)]
    #[arbor(untagged)]
    pub enum OnVariant {
        #[allow(deprecated)]
        Pair(Old, i64),
        Named {
            #[allow(deprecated)]
            old: Old,
        },
        #[expect(deprecated)]
        One(Old),
    }

    #[allow(deprecated)]
    #[derive(AData, Clone, Debug, PartialEq)]
    #[arbor(from = "Old", into = "Old")]
    pub struct AsOld(pub i64);

    #[allow(non_camel_case_types, non_snake_case, non_upper_case_globals)]
    #[derive(AData, Debug, PartialEq)]
    pub struct snake_case<item, const size: usize> {
        pub ID: item,
    }

    /// Without another derive: those of the standard library do not take what a parameter allows.
    #[derive(AData)]
    pub struct OnParameter<#[allow(non_camel_case_types)] item> {
        pub id: item,
    }

    #[allow(clippy::type_complexity)]
    #[derive(AData, Debug, PartialEq)]
    #[arbor(untagged)]
    pub(super) enum Complex {
        Nested(
            BTreeMap<String, BTreeMap<String, BTreeMap<String, Vec<Option<BTreeMap<String, Vec<Option<Vec<i64>>>>>>>>>,
        ),
    }
}

/// What the definitions of [`allowed`] still hold, and still call.
#[allow(deprecated)]
mod retired {
    use arbordb::AData;

    use super::allowed::AsOld;

    #[deprecated]
    #[derive(AData, Clone, Debug, PartialEq)]
    pub struct Old {
        pub zip: i64,
    }

    #[deprecated]
    pub fn one() -> i64 {
        1
    }

    #[deprecated]
    pub fn is_one(rank: &i64) -> bool {
        *rank == 1
    }

    impl From<Old> for AsOld {
        fn from(old: Old) -> Self {
            Self(old.zip)
        }
    }

    impl From<AsOld> for Old {
        fn from(value: AsOld) -> Self {
            Self {
                zip: value.0,
            }
        }
    }
}

#[test]
#[allow(deprecated)]
fn a_lint_that_a_definition_allows_is_allowed_on_the_code_of_the_derive() {
    use std::collections::BTreeMap;

    use allowed::{snake_case, AsOld, Complex, OnField, OnParameter, OnType, OnVariant};
    use retired::Old;

    let old = |zip| Old {
        zip,
    };

    let table = table_of(&OnType {
        id:   String::from("a"),
        old:  old(1),
        rank: 1,
    });
    assert_eq!(view::<OnType<String>>(&table).old().zip().get().unwrap(), 1);

    let table = table_of(&OnField {
        old:   old(1),
        older: vec![old(2)],
        first: None,
    });
    let older = view::<OnField>(&table).older();
    assert_eq!(older.get(0).unwrap().unwrap().zip().get().unwrap(), 2);

    for value in [
        OnVariant::Pair(old(1), 2),
        OnVariant::Named {
            old: old(1),
        },
        OnVariant::One(old(1)),
    ] {
        table_of(&value);
    }

    assert_eq!(view::<AsOld>(&table_of(&AsOld(1))).zip().get().unwrap(), 1);

    let table = table_of(&snake_case::<i64, 1> {
        ID: 1,
    });
    edit::<snake_case<i64, 1>>(&table, |value| value.ID_mut().set(&2).unwrap());
    assert_eq!(view::<snake_case<i64, 1>>(&table).ID().get().unwrap(), 2);

    let table = table_of(&Complex::Nested(BTreeMap::new()));
    let w = table.write().unwrap();

    w.store(
        "v",
        &OnParameter {
            id: 3_i64,
        },
    )
    .unwrap();
    w.commit().unwrap();
    assert_eq!(view::<OnParameter<i64>>(&table).id().get().unwrap(), 3);
}

/// A function or a type that an attribute names is used by the definition, and reported there:
/// nothing else in it would tell that it is deprecated.
#[test]
fn a_deprecated_item_that_an_attribute_names_is_reported() {
    trybuild::TestCases::new().compile_fail("tests/ui/lints/*.rs");
}
