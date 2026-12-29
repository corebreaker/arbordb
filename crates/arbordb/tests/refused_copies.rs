//! A copy refused on its source changes nothing.
//!
//! `cp` checks `Access` on each a-node of its source, and verifies each one it reads, as it copies:
//! when it reaches one its principal may not access, or one altered outside the library,
//! it fails with [`PermissionDenied`](AdbError::PermissionDenied) or [`Tampered`](AdbError::Tampered).
//! It then leaves the destination as it was, whether it would have replaced one or created it,
//! and takes back the a-nodes it copied before the failure:
//! its transaction goes on, and commits a tree whose every directory still lists,
//! with no a-node left behind, linked nowhere.

#![cfg(feature = "permissions")]

use std::{
    collections::{BTreeMap, HashMap},
    fmt::Debug,
    path::{Path, PathBuf},
};

use redb::{Database, ReadableDatabase, ReadableTable, ReadableTableMetadata, TableDefinition, TableHandle};

use arbordb::{
    acl::{AclClass, Rights},
    data::Scalar,
    index::{IndexColumn, IndexDef},
    path::VPath,
    AdbError,
    AdbResult,
    ArborDb,
    Table,
    Value,
};

/// A value of named integers.
type Fields = BTreeMap<String, i64>;

/// The data table backing the `"t"` table — an `AKey` (`u128`) to an entry blob.
const DATA: TableDefinition<u128, &'static [u8]> = TableDefinition::new("t");

/// The index the destination's files may be indexed by.
const BY_N: &str = "by_n";

/// How the table the copies run on is indexed.
#[derive(Clone, Copy, Debug)]
enum Indexing {
    /// No index: directories buffer in the write-back cache.
    None,

    /// An index that never refuses a write: directories are written straight through.
    Plain,

    /// A unique index, which may refuse what a copy lands: the copy runs under a journal.
    Unique,
}

/// All the ways a table may be indexed.
const INDEXINGS: [Indexing; 3] = [Indexing::None, Indexing::Plain, Indexing::Unique];

/// A value holding the one integer `n`.
fn n(n: i64) -> Fields {
    BTreeMap::from([(String::from("n"), n)])
}

/// A throwaway on-disk database path, for the raw count of its entries.
fn tmp_db() -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("db.redb");

    (dir, path)
}

/// Indexes the files of `dst` by their integer `n`, as `indexing` asks.
fn index(table: &Table, indexing: Indexing) {
    let unique = match indexing {
        Indexing::None => return,
        Indexing::Plain => false,
        Indexing::Unique => true,
    };

    let def = IndexDef::new(
        String::from(BY_N),
        String::from("dst/*"),
        vec![IndexColumn::asc(VPath::root().child_name("n"))],
        unique,
    );

    table.create_index(&def).unwrap();
}

/// The number of entries in each table of the database at `path`, by name.
fn entry_counts(path: &Path) -> HashMap<String, u64> {
    let db = Database::open(path).unwrap();
    let txn = db.begin_read().unwrap();

    txn.list_tables()
        .unwrap()
        .map(|handle| {
            let name = handle.name().to_string();
            let count = txn.open_untyped_table(handle).unwrap().len().unwrap();

            (name, count)
        })
        .collect()
}

/// Asserts that `result` is the refusal `expected` picks out.
#[track_caller]
fn assert_refused<T: Debug>(result: AdbResult<T>, expected: fn(&AdbError) -> bool) {
    match result {
        Err(ref error) if expected(error) => {}
        other => panic!("expected the copy to be refused, got {other:?}"),
    }
}

/// The names `ls` lists at `path`, through a read transaction of `table`.
fn names(table: &Table, path: &str) -> Vec<String> {
    let r = table.read().unwrap();

    r.ls(path)
        .unwrap()
        .iter()
        .map(|entry| entry.name().to_string())
        .collect()
}

/// Copies `src` onto `dst`, as `alice`, after the master closed `src/hidden` to her:
/// the copy fails with `PermissionDenied`, before and after its transaction commits,
/// and leaves the tree as it found it, the destination included.
fn copy_a_closed_source(dst: &str, indexing: Indexing) {
    let (_dir, path) = tmp_db();

    {
        let db = ArborDb::create(&path).unwrap().change_password("master-pw").unwrap();
        db.add_user("alice", "alice-pw", false).unwrap();

        let table = db.open_table("t").unwrap();
        index(&table, indexing);

        let w = table.write().unwrap();
        w.store("src/a", &n(1)).unwrap();
        w.store("src/hidden", &n(2)).unwrap();
        w.set_acl("src/hidden", AclClass::Other, Rights::None).unwrap();
        w.commit().unwrap();
    }

    {
        let db = ArborDb::open_with_authentication(&path, "alice", "alice-pw").unwrap();
        let table = db.open_table("t").unwrap();

        let w = table.write().unwrap();
        w.store("dst/f", &n(3)).unwrap();
        w.commit().unwrap();
    }

    let before = entry_counts(&path);

    {
        let db = ArborDb::open_with_authentication(&path, "alice", "alice-pw").unwrap();
        let table = db.open_table("t").unwrap();

        let w = table.write().unwrap();
        assert_refused(w.cp("src", dst), |error| matches!(error, AdbError::PermissionDenied(_)));

        // The transaction goes on, on the tree as it was.
        assert_eq!(w.load::<Fields>("dst/f").unwrap(), Some(n(3)), "{dst}, {indexing:?}");
        assert_eq!(w.ls("").unwrap().len(), 2, "{dst}, {indexing:?}");
        assert_eq!(w.ls("dst").unwrap().len(), 1, "{dst}, {indexing:?}");
        w.commit().unwrap();

        assert_eq!(names(&table, ""), ["dst", "src"], "{dst}, {indexing:?}");
        assert_eq!(names(&table, "dst"), ["f"], "{dst}, {indexing:?}");
        assert_eq!(table.read().unwrap().load::<Fields>("dst/f").unwrap(), Some(n(3)));

        if !matches!(indexing, Indexing::None) {
            assert_eq!(table.read().unwrap().find::<Fields>(BY_N, &[]).unwrap(), [n(3)]);
        }
    }

    assert_eq!(entry_counts(&path), before, "{dst}, {indexing:?}");
}

#[test]
fn a_copy_refused_on_its_source_keeps_the_destination_it_would_replace() {
    for indexing in INDEXINGS {
        copy_a_closed_source("dst", indexing);
    }
}

#[test]
fn a_copy_refused_on_its_source_creates_no_destination() {
    for indexing in INDEXINGS {
        copy_a_closed_source("dst/copy", indexing);
    }
}

/// Flips the last byte of the data entry whose blob contains `needle`,
/// as an attacker holding only redb, and not the integrity key, may.
fn tamper_entry_containing(path: &Path, needle: &[u8]) {
    let db = Database::open(path).unwrap();
    let txn = db.begin_write().unwrap();
    {
        let mut table = txn.open_table(DATA).unwrap();

        let mut found = None;
        for item in table.iter().unwrap() {
            let (key, value) = item.unwrap();
            if value.value().windows(needle.len()).any(|window| window == needle) {
                found = Some(key.value());
            }
        }

        let key = found.expect("no data entry contained the needle");
        let mut bytes = table.get(key).unwrap().unwrap().value().to_vec();
        *bytes.last_mut().unwrap() ^= 0x01;
        table.insert(key, bytes.as_slice()).unwrap();
    }
    txn.commit().unwrap();
}

#[test]
fn a_copy_of_a_tampered_source_keeps_the_destination_it_would_replace() {
    for indexing in INDEXINGS {
        let (_dir, path) = tmp_db();

        {
            let db = ArborDb::create(&path).unwrap().change_password("pw").unwrap();
            let table = db.open_table("t").unwrap();
            index(&table, indexing);

            let w = table.write().unwrap();
            w.store("src/a", &n(1)).unwrap();
            w.store_value("src/z", &Value::Leaf(Scalar::Str(String::from("altered"))))
                .unwrap();
            w.store("dst/f", &n(3)).unwrap();
            w.commit().unwrap();
        }

        tamper_entry_containing(&path, b"altered");
        let before = entry_counts(&path);

        {
            let db = ArborDb::open_with_authentication(&path, "master", "pw").unwrap();
            let table = db.open_table("t").unwrap();

            let w = table.write().unwrap();
            assert_refused(w.cp("src", "dst"), |error| matches!(error, AdbError::Tampered(_)));
            assert_eq!(w.load::<Fields>("dst/f").unwrap(), Some(n(3)), "{indexing:?}");
            w.commit().unwrap();

            assert_eq!(names(&table, ""), ["dst", "src"], "{indexing:?}");
            assert_eq!(names(&table, "dst"), ["f"], "{indexing:?}");
        }

        assert_eq!(entry_counts(&path), before, "{indexing:?}");
    }
}
