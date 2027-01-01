//! What a value costs, to store and to load, grows as its depth does, and no faster:
//! a value twice as deep takes about twice the memory.
//!
//! A typed `load` reaches each part of a value by its path from the root, and a `store` that builds the value does too.
//! Were each path a copy of the one above it, they would take a memory that grows with the square of the depth,
//! and the time to fill it. So would the values stored through a mutable accessor
//! (`access::store`, `MapMut::insert`, `OptMut::set`, `DocumentMut::set`, `IntervalMut::set`, `TaggedMut::set`,
//! `SeqMut::push`),
//! and those that `SetMut::insert` moves to make room for another one,
//! were the whole file decoded, then encoded again, for each vnode that they write.
//!
//! The tests count the bytes that each run asks for, rather than measure a time (see `counting`).

#![cfg(feature = "derive")]

mod counting;

use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    ops::{Bound, Range, RangeFrom, RangeInclusive, RangeTo},
    sync::Arc,
    thread,
};

use arbordb::{
    access::{self, MemTree, Reader, Writer},
    data::{AFlatten, AIdentifiable, AMut, DocumentMut, IntervalMut, Map, MapMut, OptMut, SeqMut, SetMut, TaggedMut},
    path::VPath,
    txn::WriteTxn,
    AData,
    AdbResult,
    ArborDb,
    Table,
    Value,
};

use counting::asked;

/// Asserts that what `cost` tells for a given depth, in bytes, grows about as much as the depth does.
#[track_caller]
fn assert_in_proportion(what: &str, cost: impl Fn(u32) -> usize) {
    let (once, twice) = (cost(500), cost(1_000));

    // One that grows with the square of the depth takes four times as many.
    assert!(
        2 * twice < 5 * once,
        "{what}: {once} bytes for 500 steps, and {twice} for 1,000"
    );
}

/// Runs `test` on a stack that holds a value a thousand steps deep, in a build that is not optimized.
fn on_a_large_stack(test: impl FnOnce() + Send) {
    thread::scope(|scope| {
        thread::Builder::new()
            .stack_size(32 << 20)
            .spawn_scoped(scope, test)
            .unwrap()
            .join()
            .unwrap();
    });
}

/// The table `t` of a new database, which takes a value `max` steps deep.
fn table(max: u32) -> Table {
    let db = ArborDb::builder().max_depth(max).create_in_memory().unwrap();

    db.open_table("t").unwrap()
}

/// A mutable accessor of the application's own, which holds the writer that it was opened on.
struct Raw<'t> {
    /// The writer.
    writer: Arc<dyn Writer + 't>,
    /// The path that it was opened at, the root of the value.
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

/// A box written by hand, stored as what it holds: the derive does not see through it.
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

/// A box of `value`.
fn boxed<T>(value: T) -> Boxed<T> {
    Boxed(Box::new(value))
}

/// A number, or a list or a map of such values, by turns: each variant is tried at the path of the value.
#[derive(AData, Clone, Debug, PartialEq)]
#[arbor(untagged)]
enum Untagged {
    Number(i64),
    List(Vec<Untagged>),
    Map(BTreeMap<String, Untagged>),
}

fn untagged(depth: u32) -> Untagged {
    (0..depth).fold(Untagged::Number(1), |value, step| match step % 2 {
        0 => Untagged::List(vec![value]),
        _ => Untagged::Map(BTreeMap::from([(String::from("k"), value)])),
    })
}

/// A value whose variants stand each under its name.
#[derive(AData, Clone, Debug, PartialEq)]
enum External {
    End(i64),
    List(Vec<External>),
    Next { n: i64, next: Boxed<External> },
}

fn external(depth: u32) -> External {
    (0..depth / 2).fold(External::End(1), |value, step| match step % 2 {
        0 => External::List(vec![value]),
        _ => External::Next {
            n:    1,
            next: boxed(value),
        },
    })
}

/// A value whose tag stands beside the fields of its variant.
#[derive(AData, Clone, Debug, PartialEq)]
#[arbor(tag = "type")]
enum Internal {
    End { n: i64 },
    Next { n: i64, next: Boxed<Internal> },
}

fn internal(depth: u32) -> Internal {
    let end = Internal::End {
        n: 1,
    };

    (0..depth).fold(end, |value, _| Internal::Next {
        n:    1,
        next: boxed(value),
    })
}

/// A value whose tag stands beside the content of its variant.
#[derive(AData, Clone, Debug, PartialEq)]
#[arbor(tag = "type", content = "content")]
enum Adjacent {
    End(i64),
    Next(Boxed<Adjacent>),
}

fn adjacent(depth: u32) -> Adjacent {
    (0..depth).fold(Adjacent::End(1), |value, _| Adjacent::Next(boxed(value)))
}

/// A struct that holds the next one in an option, or in a list, by turns.
#[derive(AData, Clone, Debug, Default, PartialEq)]
struct Chain {
    n:    i64,
    next: Option<Boxed<Chain>>,
    list: Vec<Chain>,
}

fn chain(depth: u32) -> Chain {
    (0..depth / 2).fold(Chain::default(), |value, step| match step % 2 {
        0 => Chain {
            n:    1,
            next: Some(boxed(value)),
            list: Vec::new(),
        },
        _ => Chain {
            n:    1,
            next: None,
            list: vec![value],
        },
    })
}

/// A value that holds the next one behind a pointer, or in a collection other than a `Vec`.
#[derive(AData, Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Standard {
    End(()),
    Boxed(Option<Box<Standard>>),
    Queue(VecDeque<Arc<Standard>>),
    Set(BTreeSet<Standard>),
    ByKey(BTreeMap<u32, Standard>),
}

fn standard(depth: u32) -> Standard {
    (0..depth / 2).fold(Standard::End(()), |value, step| match step % 4 {
        0 => Standard::Boxed(Some(Box::new(value))),
        1 => Standard::Queue(VecDeque::from([Arc::new(value)])),
        2 => Standard::Set(BTreeSet::from([value])),
        _ => Standard::ByKey(BTreeMap::from([(step, value)])),
    })
}

/// A value that holds the next one at a bound of a range.
#[derive(AData, Clone, Debug, PartialEq)]
enum Bounded {
    End(i64),
    Within(Box<Range<Bounded>>),
    Through(Box<RangeInclusive<Bounded>>),
    From(Box<RangeFrom<Bounded>>),
    To(Box<RangeTo<Bounded>>),
}

fn bounded(depth: u32) -> Bounded {
    let end = || Bounded::End(1);

    (0..depth / 2).fold(end(), |value, step| match step % 4 {
        0 => Bounded::Within(Box::new(value..end())),
        1 => Bounded::Through(Box::new(end()..=value)),
        2 => Bounded::From(Box::new(value..)),
        _ => Bounded::To(Box::new(..value)),
    })
}

/// A value that holds the next one in a variant of an enum of the standard library.
#[derive(AData, Clone, Debug, PartialEq)]
enum Trial {
    End(i64),
    Went(Box<Result<Trial, Trial>>),
    Upto(Box<Bound<Trial>>),
}

fn trial(depth: u32) -> Trial {
    (0..depth / 2).fold(Trial::End(1), |value, step| match step % 4 {
        0 => Trial::Went(Box::new(Ok(value))),
        1 => Trial::Upto(Box::new(Bound::Included(value))),
        2 => Trial::Went(Box::new(Err(value))),
        _ => Trial::Upto(Box::new(Bound::Excluded(value))),
    })
}

/// A struct stored as a list, which holds the next one in an array, in a tuple.
#[derive(AData, Clone, Debug, PartialEq)]
#[arbor(positional)]
struct Listed {
    n:    i64,
    next: Vec<(i64, [Listed; 1])>,
}

fn listed(depth: u32) -> Listed {
    let holding = |next| Listed {
        n: 1,
        next,
    };

    (0..depth / 4).fold(holding(Vec::new()), |value, _| holding(vec![(1, [value])]))
}

/// A struct whose flattened part holds the next one.
#[derive(AData, Clone, Debug, PartialEq)]
struct Flattened {
    n:    i64,
    #[arbor(flatten)]
    part: Part,
}

/// The part of a [`Flattened`].
#[derive(AData, Clone, Debug, PartialEq)]
struct Part {
    next: Vec<Flattened>,
}

fn flattened(depth: u32) -> Flattened {
    let holding = |next| Flattened {
        n:    1,
        part: Part {
            next,
        },
    };

    (0..depth / 2).fold(holding(Vec::new()), |value, _| holding(vec![value]))
}

/// A value that holds the next one where a `Writer` alone takes it, or beside what it alone takes.
#[derive(AData, Clone, Debug, PartialEq)]
enum Handed {
    End(i64),
    /// In a field that a function stores.
    Stored {
        n:    i64,
        #[arbor(store_with = "as_it_is")]
        next: Boxed<Handed>,
    },
    /// In a type written by hand, which the variant flattens.
    Merged {
        n:    i64,
        #[arbor(flatten)]
        hand: Hand,
    },
    /// Beside a field that a function stores.
    Beside {
        #[arbor(store_with = "as_it_is")]
        n:    i64,
        next: Boxed<Handed>,
    },
    /// Before a field whose function looks at it.
    LookedAt {
        next: Boxed<Handed>,
        #[arbor(store_with = "looking_around")]
        n:    i64,
    },
}

/// Stores a value as its type does.
fn as_it_is<T: AData, W: Writer>(value: &T, writer: &W, at: &VPath) -> AdbResult<()> {
    value.store(writer, at)
}

/// Stores `n`, once it has looked at what was stored before it.
fn looking_around<W: Writer>(n: &i64, writer: &W, at: &VPath) -> AdbResult<()> {
    assert_eq!(writer.keys_at(&at.child_name(".."))?, ["next"]);

    n.store(writer, at)
}

/// A type written by hand for another one to flatten, which holds the next value.
#[derive(Clone, Debug, PartialEq)]
struct Hand(Boxed<Handed>);

impl AData for Hand {
    type Mut<'t> = MapMut<'t, Handed>;
    type Ref<'t> = Map<'t, Handed>;

    fn store<W: Writer>(&self, writer: &W, at: &VPath) -> AdbResult<()> {
        writer.ensure_container(at, false)?;
        self.0.store(writer, &at.child_name("next"))
    }

    fn load<R: Reader>(reader: &R, at: &VPath) -> AdbResult<Self> {
        Boxed::load(reader, &at.child_name("next")).map(Self)
    }
}

impl AFlatten for Hand {}

/// Values that hold one another, each as `hold` has it.
fn handed(depth: u32, hold: fn(Boxed<Handed>) -> Handed) -> Handed {
    (0..depth / 2).fold(Handed::End(1), |value, _| hold(boxed(value)))
}

/// Makes a [`Handed`] of the depth that it is given.
type MakeHanded = fn(u32) -> Handed;

/// Each way for a [`Handed`] to hold the next one.
const HANDED: [(&str, MakeHanded); 4] = [
    ("a part that a function stores", |depth| {
        handed(depth, |next| Handed::Stored {
            n: 1,
            next,
        })
    }),
    ("a flattened type written by hand", |depth| {
        handed(depth, |next| Handed::Merged {
            n:    1,
            hand: Hand(next),
        })
    }),
    ("a part beside one that a function stores", |depth| {
        handed(depth, |next| Handed::Beside {
            n: 1,
            next,
        })
    }),
    ("a part that a function looks at", |depth| {
        handed(depth, |next| Handed::LookedAt {
            next,
            n: 1,
        })
    }),
];

/// A list stored as another type, which leads back to it: each `load` of one is noted while it runs.
#[derive(AData, Clone, Debug, PartialEq)]
#[arbor(from = "Untransparent", into = "Untransparent")]
struct Converted(Vec<Converted>);

/// What a [`Converted`] is stored as.
#[derive(AData, Clone, Debug, PartialEq)]
struct Untransparent {
    next: Vec<Converted>,
}

impl From<Untransparent> for Converted {
    fn from(stored: Untransparent) -> Self {
        Self(stored.next)
    }
}

impl From<Converted> for Untransparent {
    fn from(converted: Converted) -> Self {
        Self {
            next: converted.0,
        }
    }
}

fn converted(depth: u32) -> Converted {
    (0..depth / 2).fold(Converted(Vec::new()), |value, _| Converted(vec![value]))
}

/// An enum that one of its variants holds bare, behind a type stored as it: each `load` comes back to the enum,
/// at each step down, and is refused there, for the enum to try its next variant.
#[derive(AData, Clone, Debug, PartialEq)]
#[arbor(untagged)]
enum Ring {
    Number(i64),
    Linked(Link),
    List(Vec<Link>),
}

/// A [`Ring`] behind a pointer, stored as it.
#[derive(AData, Clone, Debug, PartialEq)]
#[arbor(from = "Ring", into = "Ring")]
struct Link(Box<Ring>);

impl From<Ring> for Link {
    fn from(ring: Ring) -> Self {
        Self(Box::new(ring))
    }
}

impl From<Link> for Ring {
    fn from(link: Link) -> Self {
        *link.0
    }
}

fn ring(depth: u32) -> Ring {
    (0..depth).fold(Ring::Number(1), |value, _| Ring::List(vec![value.into()]))
}

/// A dynamic value, whose lists and maps hold one another by turns.
fn dynamic(depth: u32) -> Value {
    (0..depth).fold(Value::default(), |value, step| match step % 2 {
        0 => Value::List(vec![value]),
        _ => Value::Node(BTreeMap::from([(String::from("k"), value)])),
    })
}

/// Asserts that a value that `make` makes of a given depth costs as much more to load, whatever it is loaded through,
/// as it is deeper.
fn assert_loads_in_proportion<T: AData + Clone + std::fmt::Debug + PartialEq>(name: &str, make: fn(u32) -> T) {
    // A few vnodes stand below the last step of some of these values.
    let stored = |depth| {
        let (table, value) = (table(depth + 4), make(depth));
        let w = table.write().unwrap();
        w.store("v", &value).unwrap();
        w.commit().unwrap();
        assert_eq!(table.read().unwrap().load("v").unwrap(), Some(value));

        table
    };

    assert_in_proportion(&format!("load of {name}"), |depth| {
        let r = stored(depth).read().unwrap();

        asked(|| r.load::<T>("v").unwrap())
    });

    assert_in_proportion(&format!("load of {name} through a mutable accessor"), |depth| {
        let table = stored(depth);
        let w = table.write().unwrap();
        let raw: Raw<'_> = w.fetch_mut("v").unwrap().unwrap();

        asked(|| T::load(&raw.writer, &raw.base).unwrap())
    });
}

/// Stores a value in the file `v` through a mutable accessor, and returns the path at which the value then stands.
type Operation<T> = fn(&WriteTxn, &T) -> VPath;

/// Asserts that a value that `make` makes of a given depth costs as much more to store, whatever it is stored through,
/// as it is deeper.
fn assert_stores_in_proportion<T: AData + Clone + std::fmt::Debug + PartialEq>(name: &str, make: fn(u32) -> T) {
    assert_in_proportion(&format!("store of {name}"), |depth| {
        let (table, value) = (table(depth + 4), make(depth));
        let w = table.write().unwrap();
        // The first one also has the storage of the database grow, by steps larger than what a value costs.
        w.store("v", &value).unwrap();

        asked(|| w.store("v", &value).unwrap())
    });

    // Each operation that stores a value through a mutable accessor, with what the file holds before the first one.
    let operations: [(&str, Value, Operation<T>); 6] = [
        ("access::store", Value::new_empty_node(), |w, value| {
            let raw: Raw<'_> = w.fetch_mut("v").unwrap().unwrap();
            let at = raw.base.child_name("field");
            access::store(&raw.writer, &at, value).unwrap();

            at
        }),
        ("MapMut::insert", Value::new_empty_node(), |w, value| {
            let map: MapMut<'_, T> = w.fetch_mut("v").unwrap().unwrap();
            map.insert("field", value).unwrap();

            map.path().child_name("field")
        }),
        ("IntervalMut::set", Value::new_empty_node(), |w, value| {
            let range: IntervalMut<'_, RangeFrom<T>> = w.fetch_mut("v").unwrap().unwrap();
            range.set(&(value.clone()..)).unwrap();

            range.path().child_name("start")
        }),
        ("TaggedMut::set", Value::new_empty_node(), |w, value| {
            let bound: TaggedMut<'_, Bound<T>> = w.fetch_mut("v").unwrap().unwrap();
            bound.set(&Bound::Excluded(value.clone())).unwrap();

            bound.path().child_name("Excluded")
        }),
        // An option in a list: what makes way for the value there is a `Null` leaf, where it is a removal elsewhere.
        ("OptMut::set", Value::List(vec![Value::default()]), |w, value| {
            let options: SeqMut<'_, Option<T>> = w.fetch_mut("v").unwrap().unwrap();
            let option: OptMut<'_, T> = options.get(0).unwrap().unwrap();
            option.set(Some(value)).unwrap();

            option.path().clone()
        }),
        ("SeqMut::push", Value::new_empty_list(), |w, value| {
            let list: SeqMut<'_, T> = w.fetch_mut("v").unwrap().unwrap();
            let end = list.len().unwrap() as u64;
            list.push(value).unwrap();

            list.path().child_index(end)
        }),
    ];

    for (operation, held, store) in operations {
        // The second time, an equal value stands there already, or before it for a push.
        for times in [1, 2] {
            assert_in_proportion(&format!("{operation} of {name}, {times} times"), |depth| {
                let (table, value) = (table(depth + 5), make(depth));
                let w = table.write().unwrap();
                w.store_value("v", &held).unwrap();

                let mut at = VPath::root();
                let costs = (0..times).map(|_| asked(|| at = store(&w, &value)));
                let last = costs.last().unwrap();

                let raw: Raw<'_> = w.fetch_mut("v").unwrap().unwrap();
                assert_eq!(T::load(&raw.writer, &at).unwrap(), value);

                last
            });
        }
    }
}

#[test]
fn a_load_costs_as_much_more_as_the_value_is_deeper() {
    on_a_large_stack(|| {
        assert_loads_in_proportion("an untagged enum", untagged);
        assert_loads_in_proportion("an externally tagged enum", external);
        assert_loads_in_proportion("an internally tagged enum", internal);
        assert_loads_in_proportion("an adjacently tagged enum", adjacent);
        assert_loads_in_proportion("a struct", chain);
        assert_loads_in_proportion("pointers and collections of the standard library", standard);
        assert_loads_in_proportion("ranges", bounded);
        assert_loads_in_proportion("enums of the standard library", trial);
        assert_loads_in_proportion("a positional struct, an array and a tuple", listed);
        assert_loads_in_proportion("a flattened struct", flattened);
        assert_loads_in_proportion("a type stored as another one", converted);
        assert_loads_in_proportion("an enum whose load comes back to it", ring);
        assert_loads_in_proportion("a dynamic value", dynamic);

        // A value in memory has no bytes to go through once: each vnode is looked for at its path.
        assert_in_proportion("load of a dynamic value from one in memory", |depth| {
            let value = dynamic(depth);
            let tree = MemTree::from(value.clone()).with_max_depth(depth);

            let mut loaded = Value::default();
            let cost = asked(|| loaded = Value::load(&tree, &VPath::root()).unwrap());
            assert_eq!(loaded, value);

            cost
        });
    });
}

#[test]
fn a_store_costs_as_much_more_as_the_value_is_deeper() {
    on_a_large_stack(|| {
        assert_stores_in_proportion("an untagged enum", untagged);
        assert_stores_in_proportion("an externally tagged enum", external);
        assert_stores_in_proportion("an internally tagged enum", internal);
        assert_stores_in_proportion("an adjacently tagged enum", adjacent);
        assert_stores_in_proportion("a struct", chain);
        assert_stores_in_proportion("pointers and collections of the standard library", standard);
        assert_stores_in_proportion("ranges", bounded);
        assert_stores_in_proportion("enums of the standard library", trial);
        assert_stores_in_proportion("a positional struct, an array and a tuple", listed);
        assert_stores_in_proportion("a flattened struct", flattened);
        assert_stores_in_proportion("a dynamic value", dynamic);
        for (name, make) in HANDED {
            assert_stores_in_proportion(name, make);
        }

        // An accessor that takes no other type puts one in place of the whole file, which goes as deep.
        assert_in_proportion("DocumentMut::set", |depth| {
            let (table, value) = (table(depth + 1), dynamic(depth));
            let w = table.write().unwrap();
            w.store("v", &vec![value.clone()]).unwrap();

            let document: DocumentMut<'_> = w.fetch_mut("v").unwrap().unwrap();
            let cost = asked(|| document.set(&value).unwrap());
            assert_eq!(document.get().unwrap(), value);

            cost
        });

        // Not a type stored as another one: `into` takes it by value, so that each level clones all that it holds.
    });
}

#[test]
fn a_change_of_a_set_costs_as_much_more_as_the_elements_that_it_moves_are_deeper() {
    /// What a change of a set costs, which holds, after the element that the change inserts, then removes,
    /// another one that goes `depth` steps deep.
    fn cost(depth: u32, change: fn(&SetMut<'_, Standard>)) -> usize {
        let (table, moved) = (table(depth + 4), standard(depth));
        let w = table.write().unwrap();
        w.store("v", &BTreeSet::from([moved.clone()])).unwrap();

        let set: SetMut<'_, Standard> = w.fetch_mut("v").unwrap().unwrap();
        let cost = asked(|| change(&set));
        assert!(w.load::<BTreeSet<Standard>>("v").unwrap().unwrap().contains(&moved));

        cost
    }

    on_a_large_stack(|| {
        // The end of a value is less than any that holds another one: it takes its place, then gives it back.
        assert_in_proportion("SetMut::insert", |depth| {
            cost(depth, |set| assert!(set.insert(&Standard::End(())).unwrap()))
        });

        assert_in_proportion("SetMut::insert, then SetMut::remove", |depth| {
            cost(depth, |set| {
                assert!(set.insert(&Standard::End(())).unwrap());
                assert!(set.remove(&Standard::End(())).unwrap());
            })
        });
    });
}
