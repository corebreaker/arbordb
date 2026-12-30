//! A [`Scalar`] as `AData`: a leaf whose type is known only once the program runs, as the value of a setting is.
//!
//! - It is stored as a value of its own type is, and loads from a leaf of any type, whatever type stored it. So a field
//!   may become a `Scalar`, or cease to be one, and load the values stored before.
//! - A `Null` one is a scalar as any other, but no option holds one: a `Some` of it is stored as `None` is, and loads
//!   as it, as a `Some(())` does.
//!
//! What it answers of a list, of an object and of nothing is told in `unexpected_vnodes.rs`.

use std::{
    assert_matches,
    collections::BTreeMap,
    fmt::Debug,
    net::{Ipv4Addr, Ipv6Addr, SocketAddrV4, SocketAddrV6},
    time::Duration,
};

use jiff::{
    civil::{date, time},
    SignedDuration,
    Timestamp,
};

use arbordb::{
    data::{encodes_as_stored, AIdentifiable, Bytes, Leaf, LeafMut, MapMut, Opt, OptMut, Scalar, Seq},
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

/// A scalar that holds a text.
fn text(value: &str) -> Scalar {
    Scalar::Str(String::from(value))
}

/// A scalar of each type.
fn scalars() -> Vec<Scalar> {
    vec![
        Scalar::Null,
        Scalar::Bool(true),
        Scalar::I8(-8),
        Scalar::I16(-1600),
        Scalar::I32(-42),
        Scalar::I64(i64::MIN),
        Scalar::I128(i128::MIN),
        Scalar::U8(200),
        Scalar::U16(60_000),
        Scalar::U32(u32::MAX),
        Scalar::U64(u64::MAX),
        Scalar::U128(u128::MAX),
        Scalar::F32(-1.5),
        Scalar::F64(f64::INFINITY),
        text(""),
        text("héllo/[world]"),
        Scalar::Bytes(vec![0, 1, 2, 255]),
        Scalar::Uuid(uuid::Uuid::from_u128(0x1234)),
        Scalar::Date(date(2026, 12, 29)),
        Scalar::Time(time(23, 59, 59, 250_000_000)),
        Scalar::DateTime(Timestamp::constant(1_798_502_400, 5)),
        Scalar::Duration(SignedDuration::from_millis(-90_500)),
        Scalar::StdDuration(Duration::from_millis(90_500)),
        Scalar::SystemTime(i128::MIN),
        Scalar::Ipv4Addr(Ipv4Addr::LOCALHOST),
        Scalar::Ipv6Addr(Ipv6Addr::LOCALHOST),
        Scalar::SocketAddrV4(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 80)),
        Scalar::SocketAddrV6(Box::new(SocketAddrV6::new(Ipv6Addr::LOCALHOST, 80, 7, 3))),
        Scalar::FKey("fkey:users:00000000-0000-0000-0000-000000001234".parse().unwrap()),
        #[cfg(feature = "bigint-as-scalar")]
        Scalar::BigInt(num_bigint::BigInt::from(u128::MAX) * -3),
        #[cfg(feature = "bigfloat-as-scalar")]
        Scalar::BigFloat("-12.5e40".parse().unwrap()),
        #[cfg(feature = "rational-as-scalar")]
        Scalar::Rational(arbordb::data::rational::BigRational::new(
            num_bigint::BigInt::from(-355),
            num_bigint::BigInt::from(113),
        )),
    ]
}

/// Asserts that `typed` is stored as `value`, by its `store` and by the bytes that it writes straight away,
/// and that it loads back.
#[track_caller]
fn assert_round_trips<T: AData + Debug + PartialEq>(w: &WriteTxn, typed: T, value: &Value) {
    w.store("v", &typed).unwrap();

    assert_eq!(w.load_value("v").unwrap().as_ref(), Some(value));
    assert!(encodes_as_stored(&typed).unwrap(), "{typed:?}");
    assert_eq!(w.load("v").unwrap(), Some(typed));
}

#[test]
fn a_scalar_is_stored_as_its_leaf_whatever_its_type() {
    let table = table();
    let w = table.write().unwrap();

    for scalar in scalars() {
        assert_round_trips(&w, scalar.clone(), &Value::Leaf(scalar));
    }
}

#[test]
fn a_scalar_loads_from_the_leaf_that_any_type_stored_and_is_loaded_as_its_own_type() {
    let table = table();
    let w = table.write().unwrap();

    macro_rules! assert_loads {
        ($($typed:expr => $scalar:expr),+ $(,)?) => {$({
            w.store("v", &$typed).unwrap();
            assert_eq!(w.load("v").unwrap(), Some($scalar));

            w.store("v", &$scalar).unwrap();
            assert_eq!(w.load("v").unwrap(), Some($typed));
        })+};
    }

    assert_loads!(
        5_i64 => Scalar::I64(5),
        5_u8 => Scalar::U8(5),
        String::from("text") => text("text"),
        'a' => text("a"),
        Bytes(vec![1, 2]) => Scalar::Bytes(vec![1, 2]),
        date(2026, 12, 29) => Scalar::Date(date(2026, 12, 29)),
        () => Scalar::Null,
        None::<i64> => Scalar::Null,
    );

    // A type that takes one kind of leaf alone still refuses the others.
    w.store("v", &Scalar::I64(5)).unwrap();
    assert_matches!(
        w.load::<String>("v"),
        Err(AdbError::TypeMismatch {
            expected: "str",
            found:    "i64",
        })
    );
}

#[test]
fn a_collection_holds_scalars_of_different_types() {
    let table = table();
    let w = table.write().unwrap();
    let list = || Value::List(scalars().into_iter().map(Value::Leaf).collect());

    assert_round_trips(&w, scalars(), &list());
    assert_round_trips(&w, Box::new(scalars()), &list());
    assert_round_trips(
        &w,
        (Scalar::Null, text("a"), 5_i64),
        &Value::List([Scalar::Null, text("a"), Scalar::I64(5)].map(Value::Leaf).into()),
    );

    let named = |at: usize| format!("k{at:02}");
    let entries: BTreeMap<String, Scalar> = (0..).map(named).zip(scalars()).collect();
    let object = Value::Node((0..).map(named).zip(scalars().into_iter().map(Value::Leaf)).collect());

    assert_round_trips(&w, entries, &object);
}

#[test]
fn a_null_scalar_in_an_option_loads_as_none() {
    let table = table();
    let w = table.write().unwrap();

    for scalar in scalars() {
        w.store("v", &Some(scalar.clone())).unwrap();
        assert!(encodes_as_stored(&Some(scalar.clone())).unwrap());

        let expected = (scalar != Scalar::Null).then_some(scalar);
        assert_eq!(w.load::<Option<Scalar>>("v").unwrap(), Some(expected.clone()));

        // The accessors of the option tell as much.
        let option: Opt<'_, Scalar> = w.fetch("v").unwrap().unwrap();
        let held = option.get().unwrap().map(|leaf| leaf.get().unwrap());
        assert_eq!(option.is_some().unwrap(), expected.is_some());
        assert_eq!(held, expected);
    }

    {
        let option: OptMut<'_, Scalar> = w.fetch_mut("v").unwrap().unwrap();
        option.set(Some(&Scalar::Bool(false))).unwrap();
        assert_eq!(w.load("v").unwrap(), Some(Some(Scalar::Bool(false))));

        option.set(Some(&Scalar::Null)).unwrap();
        assert_eq!(w.load("v").unwrap(), Some(None::<Scalar>));
    }

    // Outside of an option, it loads as itself.
    assert_eq!(w.load("v").unwrap(), Some(Scalar::Null));
}

#[test]
fn the_accessors_of_a_scalar_read_a_leaf_of_any_type_and_put_another_one_in_its_place() {
    let table = table();

    {
        let w = table.write().unwrap();
        w.store("v", &BTreeMap::from([(String::from("at"), 5_i64)])).unwrap();

        {
            // Some of them are as wide as the one before, and patch its bytes: the type changes all the same.
            let map: MapMut<'_, Scalar> = w.fetch_mut("v").unwrap().unwrap();
            let leaf: LeafMut<'_, Scalar> = map.get("at").unwrap().unwrap();
            assert_eq!(leaf.get().unwrap(), Scalar::I64(5));
            assert_eq!(leaf.path().to_string(), "at");

            let as_wide = [Scalar::U64(5), Scalar::F64(5.0), Scalar::I64(6)];
            for scalar in as_wide.into_iter().chain(scalars()) {
                leaf.set(&scalar).unwrap();

                assert_eq!(leaf.get().unwrap(), scalar);
                assert_eq!(w.get("v", "at").unwrap(), Some(scalar));
            }

            map.insert("as", &text("another")).unwrap();
        }

        w.store("list", &scalars()).unwrap();
        w.commit().unwrap();
    }

    let r = table.read().unwrap();
    assert_eq!(r.get("v", "as").unwrap(), Some(text("another")));

    let list: Seq<'static, Scalar> = r.fetch("list").unwrap().unwrap();
    for (at, scalar) in scalars().into_iter().enumerate() {
        let leaf: Leaf<'static, Scalar> = list.get(at).unwrap().unwrap();

        assert_eq!(leaf.get().unwrap(), scalar);
    }
}

/// The types that the derive reads, whose fields are scalars.
#[cfg(feature = "derive")]
mod derived {
    use std::ops::Bound;

    use super::*;

    /// A setting of an application, whose value is of the type that its name tells.
    #[derive(AData, Clone, Debug, PartialEq)]
    #[arbor(index(name = "by_value", columns(value, name)))]
    struct Setting {
        name:  String,
        value: Scalar,
    }

    /// The same, whose value was a number, before settings took values of any type.
    #[derive(AData, Debug, PartialEq)]
    struct NumericSetting {
        name:  String,
        value: i64,
    }

    /// A setting of the given name.
    fn setting(name: &str, value: Scalar) -> Setting {
        Setting {
            name: String::from(name),
            value,
        }
    }

    #[test]
    fn a_field_holds_a_scalar_and_loads_the_value_that_another_type_stored() {
        let table = table();
        let w = table.write().unwrap();

        for scalar in scalars() {
            let value = Value::Node(BTreeMap::from([
                (String::from("name"), Value::Leaf(text("a"))),
                (String::from("value"), Value::Leaf(scalar.clone())),
            ]));

            assert_round_trips(&w, setting("a", scalar), &value);
        }

        let numeric = NumericSetting {
            name:  String::from("size"),
            value: 5,
        };

        w.store("v", &numeric).unwrap();
        assert_eq!(w.load("v").unwrap(), Some(setting("size", Scalar::I64(5))));

        // Its accessor puts a scalar of another type there, which the type before no longer takes.
        {
            let accessor: ArborSettingMut<'_> = w.fetch_mut("v").unwrap().unwrap();
            accessor.value_mut().set(&Scalar::I64(6)).unwrap();
            assert_eq!(w.load::<NumericSetting>("v").unwrap().unwrap().value, 6);

            accessor.value_mut().set(&text("large")).unwrap();
        }

        assert_eq!(w.load("v").unwrap(), Some(setting("size", text("large"))));
        assert_matches!(w.load::<NumericSetting>("v"), Err(AdbError::TypeMismatch { .. }));
    }

    #[test]
    fn a_column_on_a_scalar_finds_a_value_by_its_type_and_by_what_it_holds() {
        let table = table();
        table.create_indexes::<Setting>("*").unwrap();

        let w = table.write().unwrap();
        for (path, value) in [
            ("a", text("5")),
            ("b", Scalar::I64(5)),
            ("c", Scalar::Null),
            ("d", Scalar::I64(-3)),
            ("e", Scalar::U8(5)),
            ("f", Scalar::I64(5)),
        ] {
            w.store(path, &setting(path, value)).unwrap();
        }

        let found = |scalar: Scalar| {
            let found: Vec<Setting> = w.find("by_value", &[scalar]).unwrap();

            found.into_iter().map(|setting| setting.name).collect::<Vec<_>>()
        };

        // Two scalars of different types are different, whatever they hold.
        assert_eq!(found(Scalar::I64(5)), ["b", "f"]);
        assert_eq!(found(Scalar::U8(5)), ["e"]);
        assert_eq!(found(text("5")), ["a"]);
        assert_eq!(found(Scalar::Null), ["c"]);
        assert_eq!(found(Scalar::I32(5)), [""; 0]);

        // A range keeps to the type of its bound.
        let numbers = w
            .query("by_value")
            .range((Bound::Unbounded, Bound::Included(Scalar::I64(5))))
            .run::<Setting>()
            .unwrap();

        assert_eq!(
            numbers.into_iter().map(|setting| setting.name).collect::<Vec<_>>(),
            ["d", "b", "f"]
        );
    }

    /// A field that is missing, beside one that takes its default.
    #[derive(AData, Debug, PartialEq)]
    struct Defaulted {
        #[arbor(default)]
        value: Scalar,
        next:  Option<Scalar>,
    }

    #[test]
    fn a_missing_scalar_is_an_error_unless_its_field_has_a_default() {
        let table = table();
        let w = table.write().unwrap();
        w.store_value(
            "v",
            &Value::Node(BTreeMap::from([(String::from("name"), Value::Leaf(text("a")))])),
        )
        .unwrap();

        assert_matches!(w.load::<Setting>("v"), Err(AdbError::PathNotFound(at)) if at.to_string() == "value");
        assert_eq!(
            w.load("v").unwrap(),
            Some(Defaulted {
                value: Scalar::Null,
                next:  None,
            })
        );
    }

    /// What a cell of a sheet holds: a formula, a leaf of any type, or more cells.
    #[derive(AData, Debug, PartialEq)]
    #[arbor(untagged)]
    enum Cell {
        Formula { source: String },
        Plain(Scalar),
        Merged(Vec<Cell>),
    }

    #[test]
    fn a_variant_that_holds_a_scalar_takes_any_leaf_and_leaves_the_rest_to_the_others() {
        let table = table();
        let w = table.write().unwrap();

        for scalar in scalars() {
            let value = Value::Leaf(scalar.clone());

            assert_round_trips(&w, Cell::Plain(scalar), &value);
        }

        for cell in [
            Cell::Formula {
                source: String::from("=A1"),
            },
            Cell::Merged(vec![Cell::Plain(Scalar::Null), Cell::Plain(text("a"))]),
        ] {
            w.store("v", &cell).unwrap();

            assert!(encodes_as_stored(&cell).unwrap());
            assert_eq!(w.load("v").unwrap(), Some(cell));
        }
    }
}
