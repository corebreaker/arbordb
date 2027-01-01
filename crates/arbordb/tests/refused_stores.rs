//! The error of a refused store tells the path from the root of the value,
//! wherever the vnode that it is refused for stands, and whatever holds it.
//!
//! Only a type written by hand is refused so, once it runs: it writes twice at one vnode,
//! or where the value has no room for the write. The derive refuses two fields at one name at compile time
//! (`tests/shared_names.rs`), and a map refuses two keys of one name by the same error (`tests/typed_keys.rs`).
//!
//! Such a type writes its bytes as if its vnode were the root of the value, and tells its path from there.
//! So does a value that an accessor stores: in both cases, what holds the vnode tells the rest of the path.

use std::{
    collections::{BTreeMap, BTreeSet, HashMap, LinkedList},
    rc::Rc,
    sync::Arc,
};

use arbordb::{
    access::{self, MemTree, Reader, Writer},
    data::{AIdentifiable, AMut, Leaf, LeafMut, MapMut, OptMut, Scalar, SeqMut, SetMut},
    path::VPath,
    txn::WriteTxn,
    AData,
    AdbResult,
    ArborDb,
    Table,
};

/// A type written by hand, stored as an object: as it should be, or in a way that is refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Stored {
    /// As it should be.
    Right,
    /// With a second scalar at the leaf `a`.
    Twice,
    /// With an object where the leaf `a` stands.
    Kind,
    /// With the second element of a list `xs` that has no first one.
    Past,
}

impl AData for Stored {
    type Mut<'t> = LeafMut<'t, i64>;
    type Ref<'t> = Leaf<'t, i64>;

    fn store<W: Writer>(&self, writer: &W, at: &VPath) -> AdbResult<()> {
        let (leaf, list) = (at.child_name("a"), at.child_name("xs"));

        writer.ensure_container(at, false)?;
        writer.put_scalar(&leaf, Scalar::I64(1))?;
        writer.ensure_container(&list, true)?;

        match self {
            Self::Right => Ok(()),
            Self::Twice => writer.put_scalar(&leaf, Scalar::I64(2)),
            Self::Kind => writer.ensure_container(&leaf, false),
            Self::Past => writer.put_scalar(&list.child_index(1), Scalar::I64(1)),
        }
    }

    fn load<R: Reader>(reader: &R, at: &VPath) -> AdbResult<Self> {
        reader.leaf_at(&at.child_name("a")).map(|_| Self::Right)
    }
}

/// Each way to be refused, with the message that tells it, in which `{at}` stands for the path of the value.
const REFUSED: [(Stored, &str); 3] = [
    (
        Stored::Twice,
        "vnode '{at}/a' is written twice: a value stores one vnode at each path",
    ),
    (
        Stored::Kind,
        "unexpected vnode at '{at}/a': expected object, found leaf",
    ),
    (Stored::Past, "list index out of range at '{at}/xs[1]': 1 (length 0)"),
];

/// The message of `refusal`, one of [`REFUSED`], for a value stored at the path whose text is `at`.
fn told_at(refusal: &str, at: &str) -> String {
    let at = if at.is_empty() { String::new() } else { format!("{at}/") };

    refusal.replace("{at}/", &at)
}

/// The message of the error of `stored`, which is refused.
#[track_caller]
fn told(stored: AdbResult<impl Sized>) -> String {
    stored.err().expect("the store is refused").to_string()
}

fn table() -> Table {
    ArborDb::create_in_memory().unwrap().open_table("t").unwrap()
}

/// The entry of a map at the key `name`.
fn entry<T>(name: &str, value: T) -> (String, T) {
    (String::from(name), value)
}

/// Asserts that a value that holds a [`Stored`] at the path `at`, which `hold` makes, is refused for that one,
/// whether its bytes are written straight away or its vnodes one after the other, and stored where that one is right.
#[track_caller]
fn assert_refused_at<T: AData>(w: &WriteTxn, at: &str, hold: impl Fn(Stored) -> T) {
    for (stored, refusal) in REFUSED {
        let value = hold(stored);

        assert_eq!(told(w.store("refused", &value)), told_at(refusal, at));
        assert_eq!(told(value.store(&MemTree::new(), &VPath::root())), told_at(refusal, at));
    }

    assert!(!w.exists("refused").unwrap());
    w.store("stored", &hold(Stored::Right)).unwrap();
}

#[test]
fn a_store_is_refused_for_the_path_from_the_root_whatever_holds_the_vnode() {
    let table = table();
    let w = table.write().unwrap();
    let right = Stored::Right;

    // At the root, and behind what is stored at the same vnode.
    assert_refused_at(&w, "", |held| held);
    assert_refused_at(&w, "", Some);
    assert_refused_at(&w, "", |held| Box::new(Rc::new(held)));

    // In a list, whatever stands before it or after it.
    assert_refused_at(&w, "[0]", |held| vec![held]);
    assert_refused_at(&w, "[2]", |held| vec![right, right, held, right]);
    assert_refused_at(&w, "[1]", |held| LinkedList::from([right, held]));
    assert_refused_at(&w, "[1]", |held| [right, held, right]);
    assert_refused_at(&w, "[2]", |held| (5_i64, String::from("x"), held));

    // In an object, at any name, even one that the text of a path takes for a step.
    assert_refused_at(&w, "b", |held| {
        BTreeMap::from([entry("a", right), entry("b", held), entry("c", right)])
    });
    assert_refused_at(&w, "10", |held| BTreeMap::from([(2_u8, right), (10, held)]));
    assert_refused_at(&w, "a/..", |held| {
        BTreeMap::from([entry("a", BTreeMap::from([entry("..", held)]))])
    });

    // Further down, through several of them.
    assert_refused_at(&w, "[1]/k[0][2]", |held| {
        let list = vec![(right, right, Some(Arc::new(held)))];

        (right, HashMap::from([entry("k", list), entry("other", vec![])]))
    });
}

#[test]
fn the_first_vnode_that_is_refused_is_the_one_told() {
    let table = table();
    let w = table.write().unwrap();
    let [(twice, first), (kind, second), _] = REFUSED;

    let lists = vec![vec![], vec![Stored::Right, twice, kind], vec![kind]];
    assert_eq!(told(w.store("v", &lists)), told_at(first, "[1][1]"));

    let lists = vec![vec![kind], vec![twice]];
    assert_eq!(told(w.store("v", &lists)), told_at(second, "[0][0]"));

    assert!(!w.exists("v").unwrap());
}

/// An accessor that stores through the writer that it is opened on, by [`access::store`].
struct Raw<'t> {
    writer: Arc<dyn Writer + 't>,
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

#[test]
fn an_operation_of_an_accessor_is_refused_for_the_path_from_the_root_of_the_value() {
    let table = table();
    let w = table.write().unwrap();
    let right = Stored::Right;

    w.store(
        "maps",
        &BTreeMap::from([entry("m", BTreeMap::from([entry("k", right)]))]),
    )
    .unwrap();
    w.store("lists", &vec![vec![], vec![right]]).unwrap();
    w.store("options", &vec![None, Some(right)]).unwrap();
    w.store("sets", &vec![BTreeSet::from([right])]).unwrap();
    let held = || ["maps", "lists", "options", "sets"].map(|path| w.load_value(path).unwrap());
    let before = held();

    let maps: MapMut<'_, BTreeMap<String, Stored>> = w.fetch_mut("maps").unwrap().unwrap();
    let map: MapMut<'_, Stored> = maps.get("m").unwrap().unwrap();
    let lists: SeqMut<'_, Vec<Stored>> = w.fetch_mut("lists").unwrap().unwrap();
    let list: SeqMut<'_, Stored> = lists.get(1).unwrap().unwrap();
    let options: SeqMut<'_, Option<Stored>> = w.fetch_mut("options").unwrap().unwrap();
    let option: OptMut<'_, Stored> = options.get(1).unwrap().unwrap();

    for (stored, refusal) in REFUSED {
        // In place of an entry, or beside it, at a name that the text of a path takes for a step.
        assert_eq!(told(map.insert("k", &stored)), told_at(refusal, "m/k"));
        assert_eq!(told(map.insert("..", &stored)), told_at(refusal, "m/.."));
        assert_eq!(told(list.push(&stored)), told_at(refusal, "[1][1]"));
        assert_eq!(told(option.set(Some(&stored))), told_at(refusal, "[1]"));

        // A map of its own holds it, at a path of its own.
        assert_eq!(
            told(maps.insert("n", &BTreeMap::from([entry("k", stored)]))),
            told_at(refusal, "n/k")
        );
    }

    // These write the value where it stands, over what they find there: it has no room for an element past the end.
    let [.., (past, refusal)] = REFUSED;
    let sets: SeqMut<'_, BTreeSet<Stored>> = w.fetch_mut("sets").unwrap().unwrap();
    let set: SetMut<'_, Stored> = sets.get(0).unwrap().unwrap();
    assert_eq!(told(set.insert(&past)), told_at(refusal, "[0][1]"));

    let raw: Raw<'_> = w.fetch_mut("maps").unwrap().unwrap();
    let at = raw.path().child_name("m").child_name("k");
    assert_eq!(told(access::store(&raw.writer, &at, &past)), told_at(refusal, "m/k"));

    // Nothing is written.
    assert_eq!(held(), before);
}

#[cfg(feature = "derive")]
mod derived {
    use super::*;

    /// A struct whose fields are written in the order of their names, rather than in that of their declaration.
    #[derive(AData)]
    struct Holder {
        rank: i64,
        held: Stored,
        also: String,
    }

    /// A struct stored as a list.
    #[derive(AData)]
    #[arbor(positional)]
    struct Placed {
        rank: i64,
        held: Stored,
    }

    /// A struct for a variant to flatten.
    #[derive(AData)]
    struct Meta {
        created: i64,
    }

    /// Stores a value as its type does.
    fn as_it_is<T: AData, W: Writer>(value: &T, writer: &W, at: &VPath) -> AdbResult<()> {
        value.store(writer, at)
    }

    /// Stores `n`, whatever it is answered about what was stored before it.
    fn looking_around<W: Writer>(n: &i64, writer: &W, at: &VPath) -> AdbResult<()> {
        let _ = writer.value_at(&at.child_name(".."));

        n.store(writer, at)
    }

    /// An enum whose variants each write their bytes straight away, but for what functions store in the last ones.
    #[derive(AData)]
    enum Choice {
        Held(Stored),
        Beside(i64, Stored),
        Named {
            held: Stored,
        },
        Merged {
            #[arbor(flatten)]
            meta: Meta,
            held: Vec<Stored>,
        },
        Handed {
            rank: i64,
            #[arbor(store_with = "as_it_is")]
            held: Stored,
        },
        LookedAt {
            held: Stored,
            #[arbor(store_with = "looking_around")]
            rank: i64,
        },
        Elements(#[arbor(store_with = "as_it_is")] i64, Stored),
    }

    #[test]
    fn a_store_of_a_derived_type_is_refused_for_the_path_from_the_root() {
        let table = table();
        let w = table.write().unwrap();
        let holder = |held| Holder {
            rank: 1,
            held,
            also: String::from("x"),
        };
        let placed = |held| Placed {
            rank: 1,
            held,
        };

        assert_refused_at(&w, "held", holder);
        assert_refused_at(&w, "[1]", placed);
        assert_refused_at(&w, "[0]/held", |held| vec![holder(held)]);
        assert_refused_at(&w, "p[1]", |held| BTreeMap::from([entry("p", placed(held))]));

        assert_refused_at(&w, "Held", Choice::Held);
        assert_refused_at(&w, "[1]/Beside[1]", |held| (true, Choice::Beside(1, held)));
        assert_refused_at(&w, "c/Named/held", |held| {
            BTreeMap::from([entry(
                "c",
                Choice::Named {
                    held,
                },
            )])
        });
        assert_refused_at(&w, "[1]/Merged/held[2]", |held| {
            let merged = Choice::Merged {
                meta: Meta {
                    created: 1,
                },
                held: vec![Stored::Right, Stored::Right, held],
            };

            (true, merged)
        });

        // A function is refused for what it stores, and its container for what stands beside it.
        assert_refused_at(&w, "[0]/Handed/held", |held| {
            vec![Choice::Handed {
                rank: 1,
                held,
            }]
        });
        assert_refused_at(&w, "LookedAt/held", |held| Choice::LookedAt {
            held,
            rank: 1,
        });
        assert_refused_at(&w, "Elements[1]", |held| Choice::Elements(1, held));
    }
}
