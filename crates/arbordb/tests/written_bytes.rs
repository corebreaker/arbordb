//! A derived type writes its bytes straight away, with no copy of the value in memory first,
//! and they are those that its `store` comes to: an enum, whatever its tagging and the shape of its variants,
//! a struct, and a type stored as another one.
//!
//! Only a `Writer` takes a field that a function of the user's own stores (`store_with`, `with`), or a flattened one:
//! the struct that holds it is built in memory first, with all that it holds,
//! and so is the variant of an enum that does, for itself alone.
//!
//! What each type is stored as is told elsewhere: `derive.rs` and `variant_fields.rs` among others.

#![cfg(feature = "derive")]

use arbordb::{
    access::{MemTree, Reader, Writer},
    data::{encodes_as_stored, Leaf, LeafMut, NodeEncoder, Scalar},
    path::VPath,
    txn::WriteTxn,
    AData,
    AdbError,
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

/// Declares, in a module of its own for each tagging, an enum whose variants take every shape,
/// and one that holds itself in some of them, with the tests of both.
macro_rules! enums {
    ($($tagging:ident $(#[$attribute:meta])?;)+) => {$(
        mod $tagging {
            use super::*;

            /// An enum whose variants take every shape, each with a `T` where it has room for one.
            #[derive(AData, Clone, Debug, PartialEq)]
            $(#[$attribute])?
            pub enum Shape<T> {
                Unit,
                NoElement(),
                NoField {},
                One(T),
                OneSkipped(#[arbor(skip)] Scratch),
                Two(i64, T),
                Twelve(i64, i64, i64, i64, i64, i64, i64, i64, i64, i64, i64, T),
                Between(#[arbor(skip)] Scratch, i64, #[arbor(skip_store)] i64, T),
                AllSkipped(#[arbor(skip)] Scratch, #[arbor(skip)] Scratch),
                Tail(T, #[arbor(skip_store_if = "is_zero", default)] i64),
                Named {
                    zeta:  T,
                    #[arbor(rename = "-n")]
                    n:     i64,
                    #[arbor(skip)]
                    cache: Scratch,
                    alpha: Option<T>,
                },
                Sparse {
                    #[arbor(skip_store_if = "is_zero", default)]
                    zeta:  i64,
                    #[arbor(rename = "-n", skip_store_if = "is_zero", default)]
                    n:     i64,
                    #[arbor(skip_store_if = "is_zero", default)]
                    alpha: i64,
                },
                Flattened {
                    zeta: T,
                    #[arbor(flatten)]
                    meta: Meta,
                },
                Custom {
                    zeta: T,
                    #[arbor(with = "twice")]
                    n:    i64,
                },
                CustomElement(T, #[arbor(store_with = "twice::store", load_with = "twice::load")] i64),
            }

            impl<T: Clone> Shape<T> {
                /// Each variant whose bytes are written straight away, with `held` wherever it has room for it.
                pub fn written(held: &T) -> Vec<Self> {
                    let held = || held.clone();
                    let sparse = left_out().map(|[zeta, n, alpha]| Self::Sparse {
                        zeta,
                        n,
                        alpha,
                    });

                    [
                        Self::Unit,
                        Self::NoElement(),
                        Self::NoField {},
                        Self::One(held()),
                        Self::OneSkipped(Scratch),
                        Self::Two(1, held()),
                        Self::Twelve(1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, held()),
                        Self::Between(Scratch, 1, 2, held()),
                        Self::AllSkipped(Scratch, Scratch),
                        Self::Tail(held(), 0),
                        Self::Tail(held(), 1),
                        Self::Named {
                            zeta:  held(),
                            n:     1,
                            cache: Scratch,
                            alpha: Some(held()),
                        },
                    ]
                    .into_iter()
                    .chain(sparse)
                    .collect()
                }

                /// Each variant that is built in memory first, with `held` where it has room for it.
                pub fn built(held: &T) -> Vec<Self> {
                    vec![
                        Self::Flattened {
                            zeta: held.clone(),
                            meta: Meta {
                                kept:    1,
                                created: 2,
                            },
                        },
                        Self::Custom {
                            zeta: held.clone(),
                            n:    3,
                        },
                        Self::CustomElement(held.clone(), 4),
                    ]
                }
            }

            /// An enum that holds itself, in a newtype variant, a tuple one and a struct one.
            #[derive(AData, Clone, Debug, PartialEq)]
            $(#[$attribute])?
            pub enum Chain {
                End(i64),
                One(Box<Chain>),
                Two(i64, Box<Chain>),
                Named { next: Box<Chain>, n: i64 },
            }

            /// A chain of `steps` variants, each of these in turn, down to a number.
            fn chain(steps: usize) -> Chain {
                (0..steps).fold(Chain::End(1), |next, step| match step % 3 {
                    0 => Chain::One(Box::new(next)),
                    1 => Chain::Two(1, Box::new(next)),
                    _ => Chain::Named {
                        next: Box::new(next),
                        n:    1,
                    },
                })
            }

            #[test]
            fn the_bytes_of_each_variant_are_those_that_its_store_comes_to() {
                let numbers = [Shape::written(&5_i64), Shape::built(&5)].concat();
                for shape in &numbers {
                    assert!(encodes_as_stored(shape).unwrap(), "{shape:?}");
                }

                // Each of them within each of them, in a list, then in a struct variant of its own.
                for shape in [Shape::written(&numbers), Shape::built(&numbers)].concat() {
                    assert!(encodes_as_stored(&shape).unwrap(), "{shape:?}");
                }

                for steps in 0..9 {
                    assert!(encodes_as_stored(&chain(steps)).unwrap(), "{steps} steps");
                }
            }

            #[test]
            fn a_variant_is_written_straight_away_but_for_one_that_holds_what_a_writer_alone_takes() {
                with_writer(|w| {
                    for shape in Shape::written(&Told) {
                        let value = stored(w, &shape);
                        assert!(told(&value).iter().all(|told| *told == "written"), "{value:?}");
                    }

                    for shape in Shape::built(&Told) {
                        assert_eq!(told(&stored(w, &shape)), ["built"], "{shape:?}");

                        // It is built for itself alone, whatever stands beside it, or holds it.
                        let beside = vec![Shape::One(Told), shape, Shape::Two(1, Told)];
                        assert_eq!(told(&stored(w, &beside)), ["written", "built", "written"]);
                        assert_eq!(
                            told(&stored(w, &Shape::Two(1, beside))),
                            ["written", "built", "written"]
                        );
                    }

                    // What it holds is built with it.
                    for shape in Shape::built(&Shape::One(Told)) {
                        assert_eq!(told(&stored(w, &shape)), ["built"], "{shape:?}");
                    }
                });
            }

            #[test]
            fn a_variant_is_refused_as_deep_as_its_store_is() {
                with_writer(|w| {
                    let refused = |stored| match stored {
                        Ok(()) => false,
                        Err(AdbError::TooDeep { max_depth: 128 }) => true,
                        Err(error) => panic!("{error}"),
                    };
                    let deep = |steps| {
                        let chain = chain(steps);
                        let deep = refused(chain.store(&MemTree::new(), &VPath::root()));
                        assert_eq!(refused(w.store("v", &chain)), deep, "{steps} steps");

                        deep
                    };

                    // A newtype variant takes no step of its own where nothing tags it.
                    assert!(!deep(1) && deep(200));
                    assert!((2..200).map(deep).is_sorted());
                });
            }
        }
    )+};
}

// Under internal tagging, the tag stands among the names of the fields, or the positions of the elements:
// `-n` and `10` go before `1x`, `2` and `alpha` after it.
enums! {
    external;
    internal #[arbor(tag = "1x")];
    adjacent #[arbor(tag = "t", content = "c")];
    adjacent_content_last #[arbor(tag = "c", content = "t")];
    untagged #[arbor(untagged)];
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

/// A type stored as an enum, which may hold it in turn.
#[derive(AData, Clone, Debug, PartialEq)]
#[arbor(from = "external::Shape<T>", into = "external::Shape<T>", bound = "T: AData + Clone")]
struct Delegated<T>(external::Shape<T>);

impl<T> From<external::Shape<T>> for Delegated<T> {
    fn from(shape: external::Shape<T>) -> Self {
        Self(shape)
    }
}

impl<T> From<Delegated<T>> for external::Shape<T> {
    fn from(delegated: Delegated<T>) -> Self {
        delegated.0
    }
}

#[test]
fn a_type_stored_as_another_one_is_written_as_that_one_is() {
    use external::Shape;

    let numbers = [Shape::written(&5_i64), Shape::built(&5)].concat();
    for shape in numbers {
        assert!(encodes_as_stored(&Delegated(shape.clone())).unwrap(), "{shape:?}");
        assert!(encodes_as_stored(&Shape::One(Delegated(shape))).unwrap());
    }

    with_writer(|w| {
        assert_eq!(told(&stored(w, &Delegated(Shape::One(Told)))), ["written"]);
        assert_eq!(
            told(&stored(w, &Delegated(Shape::Two(1, Delegated(Shape::One(Told)))))),
            ["written"]
        );

        // The other type is built in memory where it would be on its own.
        for shape in Shape::built(&Told) {
            assert_eq!(told(&stored(w, &Delegated(shape))), ["built"]);
        }
    });
}
