//! A type whose `AData` is written by hand is tested with no database, on a value in memory ([`MemTree`]):
//! what its `store` writes, and leaves of a value already there, what its `load` makes of a value built by hand,
//! and what its accessors do.
//!
//! Such a test proves something of a type only if a tree answers as a database does:
//! each answer here is compared with that of one.

use arbordb::{
    access::{self, MemTree, Reader, Writer},
    data::{AIdentifiable, AMut, ARef, Map, MapMut, Scalar, SeqMut},
    path::VPath,
    AData,
    AdbError,
    AdbResult,
    ArborDb,
    NodeKind,
    Table,
    Value,
};

use std::{assert_matches, collections::HashMap, sync::Arc};

/// A `HashMap`, stored as an object with one entry per player: its own iteration follows no order.
#[derive(Clone, Debug, PartialEq)]
struct Scores(HashMap<String, i64>);

impl Scores {
    /// The scores of these players.
    fn of(scores: &[(&str, i64)]) -> Self {
        Self(
            scores
                .iter()
                .map(|(player, score)| (String::from(*player), *score))
                .collect(),
        )
    }

    /// The path of the score of `player`, in the object at `at`.
    /// A path takes `.` and `..` for steps, to the object itself and to what holds it: no player has such a name.
    fn score(at: &VPath, player: &str) -> AdbResult<VPath> {
        match player {
            "." | ".." => Err(AdbError::InvalidPath(format!("'{player}' names no player"))),
            _ => Ok(at.child_name(player)),
        }
    }
}

impl AData for Scores {
    type Mut<'t> = MapMut<'t, i64>;
    type Ref<'t> = Map<'t, i64>;

    fn store<W: Writer>(&self, writer: &W, at: &VPath) -> AdbResult<()> {
        writer.ensure_container(at, false)?;

        // An object already there is kept: one that holds another player's score is emptied first.
        // A `Null` leaf takes its place meanwhile, so that an element of a list keeps its index.
        if writer.keys_at(at)?.iter().any(|player| !self.0.contains_key(player)) {
            writer.put_scalar(at, Scalar::Null)?;
            writer.ensure_container(at, false)?;
        }

        for (player, score) in &self.0 {
            score.store(writer, &Self::score(at, player)?)?;
        }

        Ok(())
    }

    fn load<R: Reader>(reader: &R, at: &VPath) -> AdbResult<Self> {
        let scores = reader.keys_at(at)?.into_iter().map(|player| {
            let score = i64::load(reader, &Self::score(at, &player)?)?;

            Ok((player, score))
        });

        scores.collect::<AdbResult<_>>().map(Self)
    }
}

/// A type whose `store` is the function that it holds.
struct StoredBy(fn(&dyn Writer, &VPath) -> AdbResult<()>);

impl AData for StoredBy {
    type Mut<'t> = MapMut<'t, i64>;
    type Ref<'t> = Map<'t, i64>;

    fn store<W: Writer>(&self, writer: &W, at: &VPath) -> AdbResult<()> {
        (self.0)(writer, at)
    }

    fn load<R: Reader>(_: &R, _: &VPath) -> AdbResult<Self> {
        unreachable!("only stored")
    }
}

/// Lists one in the other, the innermost with no element: a type that holds itself.
#[derive(Clone, Debug, PartialEq)]
struct Nested(Vec<Nested>);

impl Nested {
    /// One whose innermost list stands `depth` steps below the outermost.
    fn new(depth: u32) -> Self {
        (0..depth).fold(Self(Vec::new()), |held, _| Self(vec![held]))
    }
}

impl AData for Nested {
    type Mut<'t> = SeqMut<'t, Nested>;
    type Ref<'t> = <Vec<Nested> as AData>::Ref<'t>;

    fn store<W: Writer>(&self, writer: &W, at: &VPath) -> AdbResult<()> {
        self.0.store(writer, at)
    }

    fn load<R: Reader>(reader: &R, at: &VPath) -> AdbResult<Self> {
        Vec::load(reader, at).map(Self)
    }
}

/// A mutable accessor that holds the writer that it is opened on, for a type to be stored through it.
struct Raw<'t> {
    /// The writer.
    writer: Arc<dyn Writer + 't>,
    /// The path that the accessor was opened at.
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

/// The table `t` of a new database.
fn table() -> Table {
    ArborDb::create_in_memory().unwrap().open_table("t").unwrap()
}

fn leaf(n: i64) -> Value {
    Value::Leaf(Scalar::I64(n))
}

/// The object that holds `fields`.
fn object(fields: &[(&str, Value)]) -> Value {
    let fields = fields.iter().map(|(name, value)| (String::from(*name), value.clone()));

    Value::Node(fields.collect())
}

/// What an operation came to, an error by its text.
fn told<T>(answer: AdbResult<T>) -> Result<T, String> {
    answer.map_err(|error| error.to_string())
}

/// What a tree made from `before` holds once `data` is stored over it, or why it is refused.
fn stored_in_a_tree<T: AData>(before: &Value, data: &T) -> Result<Value, String> {
    let tree = MemTree::from(before.clone());
    told(data.store(&tree, &VPath::root()))?;

    Ok(tree.into_value())
}

/// What a file that held `before` holds once `data` is stored over it through a mutable accessor,
/// or why it is refused.
fn stored_in_a_file<T: AData>(table: &Table, before: &Value, data: &T) -> Result<Value, String> {
    let w = table.write().unwrap();
    w.store_value("v", before).unwrap();

    let raw: Raw<'_> = w.fetch_mut("v").unwrap().unwrap();
    told(data.store(&raw.writer, &VPath::root()))?;

    Ok(w.load_value("v").unwrap().unwrap())
}

#[test]
fn the_store_and_the_load_of_a_type_are_tested_apart() {
    let table = table();
    let w = table.write().unwrap();

    let teams: [&[(&str, i64)]; 3] = [&[], &[("zoe", 9)], &[("zoe", 9), ("amy", 1), ("mia", 5), ("bob", 2)]];

    for team in teams {
        let scores = Scores::of(team);
        let stored = team
            .iter()
            .map(|(player, score)| (*player, leaf(*score)))
            .collect::<Vec<_>>();
        let stored = object(&stored);

        // What the `store` writes.
        let tree = MemTree::new();
        scores.store(&tree, &VPath::root()).unwrap();
        assert_eq!(tree.into_value(), stored);

        w.store("v", &scores).unwrap();
        assert_eq!(w.load_value("v").unwrap().as_ref(), Some(&stored));

        // What the `load` makes of a value that the type did not store.
        let tree = MemTree::from(stored);
        assert_eq!(Scores::load(&tree, &VPath::root()).unwrap(), scores);
        assert_eq!(w.load("v").unwrap(), Some(scores));
    }
}

#[test]
fn a_store_and_a_load_fail_in_a_tree_as_they_do_in_a_database() {
    let table = table();
    let w = table.write().unwrap();

    for player in [".", ".."] {
        let refused = Scores::of(&[(player, 1)]);
        let why = refused.store(&MemTree::default(), &VPath::root());

        assert_matches!(&why, Err(AdbError::InvalidPath(why)) if why.contains(player));
        assert_eq!(told(why), told(w.store("v", &refused)));
    }

    // In place of the object, or of a score: a scalar of another type, a vnode of another kind, a name that is refused.
    let unexpected = [
        leaf(1),
        Value::List(vec![leaf(1)]),
        object(&[("amy", Value::Leaf(Scalar::Str(String::from("one"))))]),
        object(&[("amy", leaf(1)), ("bob", object(&[]))]),
        object(&[("..", leaf(1))]),
    ];

    for value in unexpected {
        w.store_value("v", &value).unwrap();
        let why = told(w.load::<Scores>("v")).unwrap_err();

        assert_eq!(told(Scores::load(&MemTree::from(value), &VPath::root())), Err(why));
    }
}

#[test]
fn a_store_over_a_value_leaves_in_a_tree_what_it_leaves_in_a_file() {
    let table = table();
    let scores = Scores::of(&[("amy", 1), ("bob", 2)]);
    let stored = object(&[("amy", leaf(1)), ("bob", leaf(2))]);

    // This type keeps the scores of the other players that it finds, where the one above clears them.
    let forgetful = StoredBy(|writer, at| {
        writer.ensure_container(at, false)?;
        writer.put_scalar(&at.child_name("amy"), Scalar::I64(1))?;

        writer.put_scalar(&at.child_name("bob"), Scalar::I64(2))
    });

    let zoe = [("amy", leaf(7)), ("zoe", leaf(9))];
    let befores = [
        object(&[]),
        object(&[("bob", object(&[("held", leaf(1))]))]),
        object(&zoe),
        Value::List(vec![leaf(3)]),
        leaf(4),
    ];

    for before in befores {
        assert_eq!(
            stored_in_a_tree(&before, &scores),
            Ok(stored.clone()),
            "over {before:?}"
        );
        assert_eq!(
            stored_in_a_file(&table, &before, &scores),
            Ok(stored.clone()),
            "over {before:?}"
        );

        assert_eq!(
            stored_in_a_tree(&before, &forgetful),
            stored_in_a_file(&table, &before, &forgetful),
            "over {before:?}"
        );
    }

    let left = object(&[("amy", leaf(1)), ("bob", leaf(2)), ("zoe", leaf(9))]);
    assert_eq!(stored_in_a_tree(&object(&zoe), &forgetful), Ok(left));
}

#[test]
fn a_second_write_at_a_vnode_is_refused_where_a_value_is_built_and_replaces_the_first_where_one_is_edited() {
    let table = table();
    let field = |at: &VPath| at.child_name("n");

    // A scalar over a scalar, then a vnode of another kind over a scalar, over a list, and over an object.
    let twice = [
        StoredBy(|writer, at| {
            writer.put_scalar(&at.child_name("n"), Scalar::I64(1))?;

            writer.put_scalar(&at.child_name("n"), Scalar::I64(2))
        }),
        StoredBy(|writer, at| {
            writer.put_scalar(&at.child_name("n"), Scalar::I64(1))?;

            writer.ensure_container(&at.child_name("n"), true)
        }),
        StoredBy(|writer, at| {
            writer.put_scalar(&at.child_name("n").child_index(0), Scalar::I64(1))?;

            writer.ensure_container(&at.child_name("n"), false)
        }),
        StoredBy(|writer, at| {
            writer.ensure_container(at, false)?;

            writer.put_scalar(at, Scalar::I64(2))
        }),
    ];

    for (index, stored) in twice.iter().enumerate() {
        // The value would lose what the first write stored: a store fails, in a tree as in a database.
        let why = stored.store(&MemTree::new(), &VPath::root()).unwrap_err();
        match index {
            0 => assert_matches!(&why, AdbError::NodeWrittenTwice(at) if *at == field(&VPath::root())),
            _ => assert_matches!(&why, AdbError::UnexpectedNode { .. }),
        }

        let w = table.write().unwrap();
        assert_eq!(told(w.store("v", stored)), Err(why.to_string()));
        drop(w);

        // Through a mutable accessor, each write is one of its own.
        let edited = stored_in_a_tree(&object(&[]), stored);
        assert!(edited.is_ok(), "{edited:?}");
        assert_eq!(edited, stored_in_a_file(&table, &object(&[]), stored));
    }

    // Removed, what a write stored leaves its place to another one.
    let removed = StoredBy(|writer, at| {
        writer.put_scalar(&at.child_name("n"), Scalar::I64(1))?;
        assert!(writer.remove(&at.child_name("n"))?);

        writer.put_scalar(&at.child_name("n"), Scalar::I64(2))
    });

    let tree = MemTree::new();
    removed.store(&tree, &VPath::root()).unwrap();
    assert_eq!(tree.into_value(), object(&[("n", leaf(2))]));
}

#[test]
fn a_tree_is_looked_at_between_two_writes() {
    let tree = MemTree::new();
    assert_eq!(tree.to_value(), object(&[]));

    let n = VPath::root().child_name("n");
    tree.put_scalar(&n, Scalar::I64(1)).unwrap();
    let before = tree.to_value();
    assert_eq!(before, object(&[("n", leaf(1))]));

    // The copy keeps what the tree held then.
    tree.ensure_container(&VPath::root().child_name("xs"), true).unwrap();
    assert!(tree.remove(&n).unwrap());
    assert_eq!(before, object(&[("n", leaf(1))]));
    assert_eq!(tree.to_value(), object(&[("xs", Value::List(Vec::new()))]));
    assert_eq!(tree.to_value(), tree.into_value());
}

/// Edits the scores of `amy`, `bob` and `zoe` through `scores`, and reads them back.
fn edit(scores: &MapMut<'_, i64>) {
    scores.insert("amy", &3).unwrap();
    scores.insert("mia", &4).unwrap();
    assert!(scores.remove("zoe").unwrap());
    assert!(!scores.remove("eve").unwrap());

    scores.get("bob").unwrap().unwrap().set(&5).unwrap();
    assert_eq!(scores.get("bob").unwrap().unwrap().get().unwrap(), 5);
    assert_eq!(scores.keys().unwrap(), ["amy", "bob", "mia"]);
}

/// Replaces the second of three options, then adds a fourth one.
fn replace(options: &SeqMut<'_, Option<i64>>) {
    options.get(1).unwrap().unwrap().set(Some(&20)).unwrap();
    options.push(&None).unwrap();

    assert_eq!(options.len().unwrap(), 4);
}

// A tree serves one thread at a time, here behind the `Arc` that an accessor holds.
#[allow(clippy::arc_with_non_send_sync)]
#[test]
fn an_accessor_reads_and_edits_a_tree_as_it_does_a_file() {
    let table = table();
    let w = table.write().unwrap();

    let before = object(&[("amy", leaf(1)), ("bob", leaf(2)), ("zoe", leaf(9))]);
    let after = object(&[("amy", leaf(3)), ("bob", leaf(5)), ("mia", leaf(4))]);

    let tree = Arc::new(MemTree::from(before.clone()));
    let writer = Arc::clone(&tree) as Arc<dyn Writer>;
    edit(&AMut::open(Arc::clone(&writer), VPath::root()));
    assert_eq!(tree.to_value(), after);

    w.store_value("scores", &before).unwrap();
    edit(&w.fetch_mut("scores").unwrap().unwrap());
    assert_eq!(w.load_value("scores").unwrap(), Some(after));

    // A value stored through an accessor's writer in one write takes one write per vnode in a tree, and comes to it.
    let scores = Scores::of(&[("eve", 6)]);
    access::store(&writer, &VPath::root(), &scores).unwrap();
    assert_eq!(tree.to_value(), object(&[("eve", leaf(6))]));

    let read: Map<'_, i64> = ARef::open(Arc::clone(&tree) as Arc<dyn Reader>, VPath::root());
    assert_eq!(read.get("eve").unwrap().unwrap().get().unwrap(), 6);
    assert_eq!(read.len().unwrap(), 1);

    // An element of a list is replaced in its place, for which a `Null` leaf takes that of the element first.
    let options = Value::List(vec![leaf(1), leaf(2), leaf(3)]);
    let replaced = Value::List(vec![leaf(1), leaf(20), leaf(3), Value::Leaf(Scalar::Null)]);

    let tree = Arc::new(MemTree::from(options.clone()));
    replace(&AMut::open(Arc::clone(&tree) as Arc<dyn Writer>, VPath::root()));
    assert_eq!(tree.to_value(), replaced);

    w.store_value("options", &options).unwrap();
    replace(&w.fetch_mut("options").unwrap().unwrap());
    assert_eq!(w.load_value("options").unwrap(), Some(replaced));
}

#[test]
fn a_tree_goes_by_the_limit_of_a_database() {
    // The one that a database has by default, then others.
    for limit in [None, Some(0), Some(7), Some(150)] {
        let db = match limit {
            Some(max) => ArborDb::builder().max_depth(max).create_in_memory(),
            None => ArborDb::create_in_memory(),
        };
        let table = db.unwrap().open_table("t").unwrap();
        let w = table.write().unwrap();

        let limited = |tree: MemTree| match limit {
            Some(max) => tree.with_max_depth(max),
            None => tree,
        };
        let new = || limited(MemTree::new());
        let max = limit.unwrap_or(128);
        assert_eq!(new().max_depth(), max);

        // As deep passes, and one step deeper is refused, to a store and to a load alike.
        let deepest = Nested::new(max);
        let tree = new();
        deepest.store(&tree, &VPath::root()).unwrap();
        w.store("v", &deepest).unwrap();
        assert_eq!(w.load_value("v").unwrap(), Some(tree.to_value()));
        assert_eq!(Nested::load(&tree, &VPath::root()).unwrap(), deepest);

        let deeper = Nested::new(max + 1);
        for refused in [deeper.store(&new(), &VPath::root()), w.store("v", &deeper)] {
            assert_matches!(refused, Err(AdbError::TooDeep { max_depth }) if max_depth == max);
        }

        // A tree holds a deeper value whole, as a file does that was written under a higher limit.
        let value = Value::List(vec![tree.into_value()]);
        let tree = limited(MemTree::from(value.clone()));
        assert_eq!(tree.max_depth(), max);
        assert_eq!(tree.kind_at(&VPath::root()).unwrap(), Some(NodeKind::List));
        assert_matches!(
            Nested::load(&tree, &VPath::root()),
            Err(AdbError::TooDeep { max_depth }) if max_depth == max
        );
        assert_eq!(tree.into_value(), value);
    }
}
