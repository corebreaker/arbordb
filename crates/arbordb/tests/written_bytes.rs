//! A derived struct writes its bytes straight away, with no copy of the value in memory first,
//! and they are those that its `store` comes to.
//!
//! Only a `Writer` takes a field that a function of the user's own stores (`store_with`, `with`), or a flattened one:
//! the struct that holds it is built in memory first, with all that it holds.
//!
//! What each type is stored as is told elsewhere: `derive.rs` among others.

#![cfg(feature = "derive")]

use arbordb::{
    access::{Reader, Writer},
    data::{encodes_as_stored, Leaf, LeafMut, NodeEncoder, Scalar},
    path::VPath,
    txn::WriteTxn,
    AData,
    AdbResult,
    ArborDb,
    Value,
};

/// What tells how it was stored: by its bytes, straight away, or by its `store`.
/// The two write another text on purpose, which a type of an application must never do.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Told;

impl AData for Told {
    type Mut<'t> = LeafMut<'t, String>;
    type Ref<'t> = Leaf<'t, String>;

    fn store<W: Writer>(&self, writer: &W, at: &VPath) -> AdbResult<()> {
        writer.put_scalar(at, Scalar::Str(String::from("built")))
    }

    fn encode_node(&self, enc: &mut NodeEncoder) -> AdbResult<u32> {
        enc.leaf(&Scalar::Str(String::from("written")))
    }

    fn load<R: Reader>(reader: &R, at: &VPath) -> AdbResult<Self> {
        reader.leaf_at(at).map(|_| Self)
    }
}

/// How each [`Told`] of `value` was stored, in the order of the value.
fn told(value: &Value) -> Vec<&str> {
    match value {
        Value::Leaf(Scalar::Str(text)) if text == "built" || text == "written" => vec![text],
        Value::Leaf(_) => Vec::new(),
        Value::List(elements) => elements.iter().flat_map(told).collect(),
        Value::Node(fields) => fields.values().flat_map(told).collect(),
    }
}

/// Runs `test` on a writer of a new database.
fn with_writer(test: impl FnOnce(&WriteTxn)) {
    let db = ArborDb::create_in_memory().unwrap();
    let table = db.open_table("t").unwrap();

    test(&table.write().unwrap());
}

/// What the database holds once `w` has stored `typed` there.
#[track_caller]
fn stored<T: AData>(w: &WriteTxn, typed: &T) -> Value {
    w.store("v", typed).unwrap();

    w.load_value("v").unwrap().unwrap()
}

/// A type that is not `AData`, which a skipped field or element may hold all the same.
#[derive(Clone, Debug, Default, PartialEq)]
struct Scratch;

/// A struct for the others to flatten.
#[derive(AData, Clone, Debug, PartialEq)]
struct Meta {
    kept:    i64,
    created: i64,
}

/// Stores an `i64` doubled, and loads it halved: the module of `with`.
mod twice {
    use arbordb::{
        access::{Reader, Writer},
        path::VPath,
        AData,
        AdbResult,
    };

    /// Stores `value` doubled.
    pub fn store<W: Writer>(value: &i64, writer: &W, at: &VPath) -> AdbResult<()> {
        (value * 2).store(writer, at)
    }

    /// Loads a value stored doubled.
    pub fn load<R: Reader>(reader: &R, at: &VPath) -> AdbResult<i64> {
        Ok(i64::load(reader, at)? / 2)
    }
}

/// Whether `n` is zero: the predicate of `skip_store_if`.
fn is_zero(n: &i64) -> bool {
    *n == 0
}

/// Each way to leave out some of three numbers, or none, where a zero is one that `skip_store_if` leaves out.
fn left_out() -> impl Iterator<Item = [i64; 3]> {
    (0..8).map(|ways: i64| [ways & 1, ways & 2, ways & 4])
}

/// A struct that writes each of its fields, whatever their attributes.
#[derive(AData, Clone, Debug, PartialEq)]
struct Plain<T> {
    zeta:  T,
    #[arbor(skip)]
    cache: Scratch,
    #[arbor(skip_store_if = "is_zero", default)]
    n:     i64,
    alpha: T,
}

/// A struct that flattens another one.
#[derive(AData, Clone, Debug, PartialEq)]
struct Flattened<T> {
    zeta: T,
    #[arbor(flatten)]
    meta: Meta,
}

/// A struct stored as a list, but for a field that a function of its own stores.
#[derive(AData, Clone, Debug, PartialEq)]
#[arbor(positional)]
struct Custom<T> {
    first: T,
    #[arbor(with = "twice")]
    n:     i64,
}

/// A struct with no field.
#[derive(AData, Clone, Debug, PartialEq)]
struct Empty {}

/// A struct that may leave out each of its fields.
#[derive(AData, Clone, Debug, PartialEq)]
struct Sparse {
    #[arbor(skip_store_if = "is_zero", default)]
    zeta:  i64,
    #[arbor(skip_store_if = "is_zero", default)]
    n:     i64,
    #[arbor(skip_store_if = "is_zero", default)]
    alpha: i64,
}

/// A struct stored as a list, which may leave out its last field.
#[derive(AData, Clone, Debug, PartialEq)]
#[arbor(positional)]
struct Tail<T> {
    #[arbor(skip)]
    cache: Scratch,
    first: T,
    #[arbor(skip_store_if = "is_zero", default)]
    last:  i64,
}

#[test]
fn a_struct_is_written_straight_away_unless_it_holds_what_a_writer_alone_takes() {
    let plain = |n| Plain {
        zeta: Told,
        cache: Scratch,
        n,
        alpha: Told,
    };
    let tail = |last| Tail {
        cache: Scratch,
        first: Told,
        last,
    };
    let flattened = Flattened {
        zeta: Told,
        meta: Meta {
            kept:    1,
            created: 2,
        },
    };
    let custom = Custom {
        first: Told,
        n:     3,
    };

    with_writer(|w| {
        assert_eq!(told(&stored(w, &plain(0))), ["written", "written"]);
        assert_eq!(told(&stored(w, &plain(1))), ["written", "written"]);
        assert_eq!(told(&stored(w, &tail(0))), ["written"]);
        assert_eq!(told(&stored(w, &tail(1))), ["written"]);
        assert_eq!(told(&stored(w, &flattened)), ["built"]);
        assert_eq!(told(&stored(w, &custom)), ["built"]);

        // What holds such a struct is written all the same.
        assert_eq!(
            told(&stored(w, &(Told, flattened, custom, Told))),
            ["written", "built", "built", "written"]
        );
    });
}

#[test]
fn the_bytes_of_a_struct_that_leaves_out_some_of_its_fields_are_those_that_its_store_comes_to() {
    assert!(encodes_as_stored(&Empty {}).unwrap());

    for [zeta, n, alpha] in left_out() {
        let sparse = Sparse {
            zeta,
            n,
            alpha,
        };
        let tail = Tail {
            cache: Scratch,
            first: zeta,
            last:  n,
        };

        assert!(encodes_as_stored(&sparse).unwrap(), "{sparse:?}");
        assert!(encodes_as_stored(&tail).unwrap(), "{tail:?}");
    }
}
