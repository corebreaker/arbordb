//! The entry of each a-node records its parent, the directory that holds it, whatever put the a-node there.
//!
//! The parents lead from an a-node, known by its key, to its path. A write that recorded another one,
//! or a move that kept the former one, would have them lead where the a-node is not,
//! with every read by a path as right as before.
//! So the tests read the entries through redb alone,
//! and compare what they record with the directories that lead to their a-nodes.
//! They compare as well the path that the key of each a-node tells with the one where it stands,
//! before the change is committed, then after.
//!
//! No entry of a database of the format of ArborDb 1.0 records anything, whatever is written there
//! (see `older_databases.rs`): under `--cfg arbordb_format_1`, the tests check that none does,
//! and that each key leads to its path all the same.

mod raw_entries;

use std::{
    assert_matches,
    collections::{BTreeMap, BTreeSet},
    path::PathBuf,
};

use tempfile::TempDir;

use arbordb::{
    data::{MapMut, SetMut},
    entry::EntryKind,
    index::{IndexColumn, IndexDef},
    path::VPath,
    txn::{ReadTxn, WriteTxn},
    AdbError,
    AdbResult,
    ArborDb,
    Durability,
    Table,
};

use raw_entries::{assert_tree, entries, RECORDS_PARENTS};

/// A value of named integers.
type Fields = BTreeMap<String, i64>;

/// A value of one integer, `n`.
fn n(n: i64) -> Fields {
    BTreeMap::from([(String::from("n"), n)])
}

/// How the tables of a database are indexed, which tells the way that a write takes.
#[derive(Clone, Copy, Debug)]
enum Indexing {
    /// No index: a transaction holds the directories that it changes, and the files that it edits, until it commits.
    None,

    /// An index that refuses nothing: each write reaches the engine at once.
    Plain,

    /// A unique index, which may refuse what a write lands: a journal records what each a-node held before it.
    Unique,
}

/// All the ways that the tables of a database may be indexed.
const INDEXINGS: [Indexing; 3] = [Indexing::None, Indexing::Plain, Indexing::Unique];

/// Indexes the values that `pattern` selects in `table` by their integer `n`, as `indexing` tells.
fn index(table: &Table, pattern: &str, indexing: Indexing) {
    let unique = match indexing {
        Indexing::None => return,
        Indexing::Plain => false,
        Indexing::Unique => true,
    };

    let by_n = IndexColumn::asc(VPath::root().child_name("n"));
    let def = IndexDef::new(String::from("by_n"), String::from(pattern), vec![by_n], unique);

    table.create_index(&def).unwrap();
}

/// Fills `table` with the tree that the changes start from.
fn fill(table: &Table) {
    let w = table.write().unwrap().with_durability(Durability::None);
    for (path, value) in [("a/f", 1), ("a/sub/g", 2), ("b/h", 3), ("top", 4)] {
        w.store(path, &n(value)).unwrap();
    }

    w.store("a/set", &BTreeSet::from([1i64, 2])).unwrap();
    w.mkdir("empty").unwrap();
    w.commit().unwrap();
}

/// Sets the integer `name` of the file at `path`, through a mutable accessor.
fn edit(w: &WriteTxn, path: &str, name: &str) -> AdbResult<()> {
    let value: MapMut<'_, i64> = w.fetch_mut(path)?.expect("a file is at the path");

    value.insert(name, &10)
}

/// A change of the tree of [`fill`], by what it does.
type Change = (&'static str, fn(&WriteTxn) -> AdbResult<()>);

/// The changes: each kind of mutation, whatever it finds at its place, then several of them in one transaction,
/// each of which finds there what the one before left, written yet or not.
const CHANGES: [Change; 39] = [
    ("a file in the root", |w| w.store("new", &n(10))),
    ("a file in new directories", |w| w.store("new/deep/f", &n(10))),
    ("a file over another one", |w| w.store("a/f", &n(10))),
    ("a file over a directory", |w| w.store("a", &n(10))),
    ("new directories", |w| w.mkdir("new/deep")),
    ("a removal", |w| w.rm("a/sub").map(drop)),
    ("an edit in place", |w| edit(w, "a/f", "n")),
    ("an edit that adds a field", |w| edit(w, "a/f", "other")),
    ("an edit that looks at the value first", |w| {
        let set: SetMut<'_, i64> = w.fetch_mut("a/set")?.expect("a file is at the path");

        set.insert(&10).map(drop)
    }),
    //
    ("a move in the same directory", |w| w.mv("a/f", "a/renamed")),
    ("a move in the root", |w| w.mv("a", "renamed")),
    ("a move to another directory", |w| w.mv("a/f", "b/f")),
    ("a move to a new directory", |w| w.mv("a/f", "new/deep/f")),
    ("a move to the root", |w| w.mv("a/f", "f")),
    ("a move out of the root", |w| w.mv("top", "a/top")),
    ("a move over a file", |w| w.mv("a/f", "b/h")),
    ("a move over a directory", |w| w.mv("top", "a")),
    ("a move of a directory", |w| w.mv("a", "b/a")),
    ("a move of an empty directory", |w| w.mv("empty", "a/empty")),
    ("a move of a directory over another one", |w| w.mv("a/sub", "b")),
    ("a move of a directory over a file", |w| w.mv("a/sub", "top")),
    //
    ("a copy in the same directory", |w| w.cp("a/f", "a/copy")),
    ("a copy to another directory", |w| w.cp("a/f", "b/f")),
    ("a copy over a file", |w| w.cp("a/f", "b/h")),
    ("a copy of a directory", |w| w.cp("a", "new/a")),
    ("a copy of a directory over another one", |w| w.cp("a", "b")),
    //
    ("a move and back", |w| {
        w.mv("a/f", "b/f")?;
        w.mv("b/f", "a/f")
    }),
    ("a file stored, then moved", |w| {
        w.store("a/new", &n(10))?;
        w.mv("a/new", "b/new")
    }),
    ("a file edited, then moved", |w| {
        edit(w, "a/f", "other")?;
        w.mv("a/f", "b/f")
    }),
    ("a file moved, then edited", |w| {
        w.mv("a/f", "b/f")?;
        edit(w, "b/f", "other")
    }),
    ("a file moved, then stored again", |w| {
        w.mv("a/f", "b/f")?;
        w.store("b/f", &n(10))
    }),
    ("a directory created, then moved", |w| {
        w.store("new/f", &n(10))?;
        w.mv("new", "b/new")
    }),
    ("a directory filled, then moved", |w| {
        w.store("a/new", &n(10))?;
        w.mv("a", "b/a")
    }),
    ("a directory moved, then filled", |w| {
        w.mv("a", "b/a")?;
        w.store("b/a/new", &n(10))
    }),
    ("a directory moved, then copied", |w| {
        w.mv("a", "b/a")?;
        w.cp("b/a", "empty/a")
    }),
    ("a directory copied, then filled by a move", |w| {
        w.cp("a", "copy")?;
        w.mv("b/h", "copy/sub/h")
    }),
    ("a directory moved into what it held", |w| {
        w.mv("a/sub", "sub")?;
        w.mv("a", "sub/a")
    }),
    ("two directories that change places", |w| {
        w.mv("a/sub", "aside")?;
        w.mv("empty", "a/sub")?;
        w.mv("aside", "empty")
    }),
    ("a directory removed, then stored again", |w| {
        w.rm("a")?;
        w.store("a/f", &n(10))
    }),
];

/// Writes the function `$read_all`, which reads everything that a `$txn` finds in directory `dir`, and below it:
/// each a-node at its path, then by its key, which leads to that path.
macro_rules! read_all {
    ($read_all:ident, $txn:ty) => {
        fn $read_all(txn: &$txn, dir: &str, case: &str) {
            for entry in txn.ls(dir).unwrap() {
                let (path, key) = (format!("{dir}/{}", entry.name()), entry.key());
                let told = txn.path_of(key).unwrap().map(|path| format!("/{path}"));
                assert_eq!(told.as_deref(), Some(path.as_str()), "{case}");
                assert_eq!(txn.key_of(&path).unwrap(), Some(key), "'{path}', {case}");

                match entry.kind() {
                    EntryKind::Dir => {
                        assert_eq!(txn.ls(key).unwrap(), txn.ls(&path).unwrap(), "'{path}', {case}");
                        $read_all(txn, &path, case);
                    }
                    EntryKind::File => {
                        let value = txn.load_value(&path).unwrap();
                        assert!(value.is_some(), "'{path}', {case}");
                        assert_eq!(txn.load_value(key).unwrap(), value, "'{path}', {case}");
                    }
                }
            }
        }
    };
}

read_all!(read_all, ReadTxn);
read_all!(read_all_written, WriteTxn);

/// A path for a database file, in a folder of its own, removed with it.
fn tmp_db() -> (TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("db.redb");

    (dir, path)
}

/// Makes each of [`CHANGES`] in a table of its own, in the database at `path` that `create` makes,
/// then has `read` open it again, for everything there to be read, before it checks each entry.
fn check_each_change(indexing: Indexing, create: fn(&PathBuf) -> ArborDb, read: fn(&PathBuf) -> ArborDb) {
    let (_dir, path) = tmp_db();
    let table = |at: usize| format!("t{at}");

    {
        let db = create(&path);
        for at in 0..CHANGES.len() {
            index(&db.open_table(&table(at)).unwrap(), "b/*", indexing);
        }

        for (at, (change, make)) in CHANGES.iter().enumerate() {
            let table = db.open_table(&table(at)).unwrap();
            fill(&table);

            let w = table.write().unwrap().with_durability(Durability::None);
            make(&w).unwrap_or_else(|error| panic!("{change}, {indexing:?}: {error}"));
            w.commit().unwrap();
        }
    }

    {
        let db = read(&path);
        for (at, (change, _)) in CHANGES.iter().enumerate() {
            let r = db.open_table(&table(at)).unwrap().read().unwrap();

            read_all(&r, "", &format!("{change}, {indexing:?}"));
        }
    }

    for (at, (change, _)) in CHANGES.iter().enumerate() {
        let case = format!("{change}, {indexing:?}");

        assert_tree(&entries(&path, &table(at)), RECORDS_PARENTS, &case);
    }
}

#[test]
fn each_entry_records_the_directory_that_holds_its_a_node_whatever_put_it_there() {
    for indexing in INDEXINGS {
        check_each_change(
            indexing,
            |path| ArborDb::create(path).unwrap(),
            |path| ArborDb::open(path).unwrap(),
        );
    }
}

/// On a protected database, an a-node that a move writes again is sealed again:
/// what reads it back verifies the seal of everything that it reads.
#[cfg(feature = "permissions")]
#[test]
fn each_entry_of_a_protected_database_does_so_under_its_seal() {
    for indexing in INDEXINGS {
        check_each_change(
            indexing,
            |path| ArborDb::create(path).unwrap().change_password("pw").unwrap(),
            |path| ArborDb::open_with_authentication(path, "master", "pw").unwrap(),
        );
    }
}

/// The transaction that makes a change finds by its key each a-node where the change put it,
/// from what it holds until it commits, or from the engine.
#[test]
fn each_key_leads_the_transaction_of_a_change_where_its_a_node_stands() {
    let databases: [fn() -> ArborDb; _] = [
        || ArborDb::create_in_memory().unwrap(),
        #[cfg(feature = "permissions")]
        || ArborDb::create_in_memory().unwrap().change_password("pw").unwrap(),
    ];

    for create in databases {
        for indexing in INDEXINGS {
            let db = create();

            for (at, (change, make)) in CHANGES.iter().enumerate() {
                let table = db.open_table(&format!("t{at}")).unwrap();
                index(&table, "b/*", indexing);
                fill(&table);

                let w = table.write().unwrap();
                make(&w).unwrap();
                read_all_written(&w, "", &format!("{change}, {indexing:?}"));
            }
        }
    }
}

/// A generator of numbers, a splitmix64: it draws the same ones each time.
struct Draw(u64);

impl Draw {
    /// A number below `bound`.
    fn below(&mut self, bound: usize) -> usize {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);

        let mut drawn = self.0;
        drawn = (drawn ^ (drawn >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        drawn = (drawn ^ (drawn >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);

        ((drawn ^ (drawn >> 31)) % bound as u64) as usize
    }

    /// A path of one name to four, among a few of them.
    fn path(&mut self) -> String {
        let names: Vec<&str> = (0..=self.below(4)).map(|_| ["a", "b", "c"][self.below(3)]).collect();

        names.join("/")
    }
}

#[test]
fn a_long_run_of_changes_keeps_each_entry_so() {
    for indexing in INDEXINGS {
        let (_dir, path) = tmp_db();
        index(
            &ArborDb::create(&path).unwrap().open_table("t").unwrap(),
            "*/*",
            indexing,
        );

        let mut draw = Draw(175);
        let (mut made, mut refused) = (0, 0);

        for round in 0..60 {
            let case = format!("round {round}, {indexing:?}");

            {
                let table = ArborDb::open(&path).unwrap().open_table("t").unwrap();
                let w = table.write().unwrap().with_durability(Durability::None);

                for _ in 0..12 {
                    let (path, other) = (draw.path(), draw.path());
                    let value = n(draw.below(8) as i64);

                    let change = match draw.below(12) {
                        0..4 => w.store(&path, &value),
                        4 => w.mkdir(&path),
                        5 => w.rm(&path).map(drop),
                        6 => w.cp(&path, &other),
                        7 => match w.fetch_mut::<MapMut<'_, i64>>(&path) {
                            Ok(Some(file)) => file.insert("n", &value["n"]),
                            missing => missing.map(drop),
                        },
                        _ => w.mv(&path, &other),
                    };

                    // A change that what is there refuses changes nothing, and the transaction goes on.
                    match change {
                        Ok(()) => made += 1,
                        Err(_) => refused += 1,
                    }
                }

                // One transaction out of two reads nothing before it ends.
                if draw.below(2) > 0 {
                    read_all_written(&w, "", &case);
                }

                // A transaction that is dropped leaves everything as it was.
                if draw.below(4) > 0 {
                    w.commit().unwrap();
                }
            }

            read_all(
                &ArborDb::open(&path).unwrap().open_table("t").unwrap().read().unwrap(),
                "",
                &case,
            );
            assert_tree(&entries(&path, "t"), RECORDS_PARENTS, &case);
        }

        assert!(made > 200 && refused > 100, "{made} changes made, {refused} refused");
    }
}

#[test]
fn a_change_that_a_unique_index_refuses_leaves_each_entry_as_it_was() {
    // Each of them lands a value whose `n` is that of another one, two names below the root.
    let changes: [Change; 6] = [
        ("a file in a new directory", |w| w.store("new/f", &n(3))),
        ("an edit", |w| edit(w, "tens/f", "n")),
        ("a move", |w| w.mv("same", "b/same")),
        ("a move to a new directory", |w| w.mv("same", "new/same")),
        ("a move of a directory", |w| w.mv("deep/dir", "dir")),
        ("a copy of a directory", |w| w.cp("deep/dir", "dir")),
    ];

    for (change, make) in changes {
        let (_dir, path) = tmp_db();

        {
            let table = ArborDb::create(&path).unwrap().open_table("t").unwrap();
            index(&table, "*/*", Indexing::Unique);
            fill(&table);

            let w = table.write().unwrap();
            for (path, value) in [("same", 3), ("deep/dir/same", 3), ("ten/f", 10), ("tens/f", 11)] {
                w.store(path, &n(value)).unwrap();
            }
            w.commit().unwrap();
        }

        let before = entries(&path, "t");
        assert_tree(&before, RECORDS_PARENTS, change);

        {
            let table = ArborDb::open(&path).unwrap().open_table("t").unwrap();
            let w = table.write().unwrap();
            assert_matches!(make(&w), Err(AdbError::UniqueViolation { .. }), "{change}");
            w.commit().unwrap();
        }

        assert_eq!(entries(&path, "t"), before, "{change}");
    }
}
