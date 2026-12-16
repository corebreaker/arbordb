//! The guest of a protected database is read-only: it registers and drops no index.
//!
//! [`Table::write`] refuses the guest a write transaction, and so does each call that manages the indexes of a table,
//! with [`PermissionDenied`](AdbError::PermissionDenied), before it begins one:
//! [`create_index`](Table::create_index), [`ensure_index`](Table::ensure_index), [`delete_index`](Table::delete_index),
//! and their counterparts for the indexes that a type declares, even where the call would change nothing.
//! It leaves the registry of the indexes, the entries of the index table and the requirements of the file as they were:
//! an index the guest would drop stays, and a unique index it would register refuses no store of the master.
//! An authenticated user still manages the indexes of a table.

#![cfg(feature = "permissions")]

use arbordb::{
    index::{AIndexed, IndexColumn, IndexDef, Nulls},
    path::VPath,
    AdbError,
    ArborDb,
    Table,
};

use redb::{Database, ReadableDatabase, ReadableTable, TableDefinition};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};

/// A user: an age, which the indexes key.
type User = BTreeMap<String, i64>;

/// The records of a raw table, each key beside its value, in key order.
type Records<K> = Vec<(K, Vec<u8>)>;

/// The pattern of the indexed users.
const USERS: &str = "users/*";

/// The message with which [`Table::write`] refuses the guest.
const READ_ONLY: &str = "the guest user is read-only";

/// The reserved metadata table, as the raw engine sees it:
/// it holds the registry of the indexes, and the requirements of the file.
const METADATA: TableDefinition<&str, &[u8]> = TableDefinition::new("$metadata");

/// The shared index table, as the raw engine sees it.
const INDEX: TableDefinition<&[u8], &[u8]> = TableDefinition::new("$index");

fn user(age: i64) -> User {
    BTreeMap::from([(String::from("age"), age)])
}

/// The index that the master registers: the ages of the users, in ascending order.
fn by_age(pattern: &str) -> IndexDef {
    let columns = vec![IndexColumn::asc(VPath::root().child_name("age"))];

    IndexDef::new(String::from("by_age"), String::from(pattern), columns, false)
}

/// A unique index over the ages of the users, whose `Null`s are not distinct:
/// its registration makes the file require `unique-nulls-not-distinct`, which ArborDb 1.0.0 lacks.
fn by_age_strict(pattern: &str) -> IndexDef {
    let columns = vec![IndexColumn::asc(VPath::root().child_name("age"))];

    IndexDef::new(String::from("by_age_strict"), String::from(pattern), columns, true).with_nulls(Nulls::NotDistinct)
}

/// A type whose `AIndexed` impl, written by hand, declares both indexes.
struct Aged;

impl AIndexed for Aged {
    fn index_defs(pattern: &str) -> Vec<IndexDef> {
        vec![by_age(pattern), by_age_strict(pattern)]
    }
}

/// A type that declares no index.
struct Plain;

impl AIndexed for Plain {
    fn index_defs(_: &str) -> Vec<IndexDef> {
        Vec::new()
    }
}

/// A throwaway database file: the guest is the principal of a protected database reopened without credentials.
fn tmp_db() -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("db.redb");

    (dir, path)
}

/// Every record of `$metadata` and every entry of `$index` in the database file at `path`,
/// as the raw engine reads them: the registry of the indexes, the requirements of the file,
/// and the entries of every index.
fn records(path: &Path) -> (Records<String>, Records<Vec<u8>>) {
    let db = Database::open(path).unwrap();
    let txn = db.begin_read().unwrap();

    let meta = txn.open_table(METADATA).unwrap();
    let meta = meta
        .iter()
        .unwrap()
        .map(|row| {
            let (key, value) = row.unwrap();

            (key.value().to_owned(), value.value().to_vec())
        })
        .collect();

    let index = txn.open_table(INDEX).unwrap();
    let index = index
        .iter()
        .unwrap()
        .map(|row| {
            let (key, value) = row.unwrap();

            (key.value().to_vec(), value.value().to_vec())
        })
        .collect();

    (meta, index)
}

/// The ages of the users that `by_age` holds, in its order.
fn indexed_ages(table: &Table) -> Vec<i64> {
    let users = table.read().unwrap().find::<User>("by_age", &[]).unwrap();

    users.iter().map(|user| user["age"]).collect()
}

#[test]
fn a_guest_neither_registers_nor_drops_an_index() {
    let (_dir, path) = tmp_db();

    // The master registers `by_age`, and stores two users, which it indexes.
    {
        let master = ArborDb::create(&path).unwrap().change_password("pw").unwrap();
        let table = master.open_table("t").unwrap();
        table.create_index(&by_age(USERS)).unwrap();

        let w = table.write().unwrap();
        w.store("users/ann", &user(30)).unwrap();
        w.store("users/bob", &user(40)).unwrap();
        w.commit().unwrap();
    }

    let before = records(&path);
    assert_eq!(before.1.len(), 2, "the index holds an entry per user");

    // The guest is refused each call, as `Table::write` refuses it, whether the call would register an index,
    // or drop one, or change nothing (a no-op): keep the index as it is, find no index of its name, or none to manage.
    {
        let guest = ArborDb::open(&path).unwrap();
        let table = guest.open_table("t").unwrap();
        assert!(guest.is_readonly());

        let calls = [
            ("write", table.write().map(|_| ())),
            ("create_index", table.create_index(&by_age_strict(USERS))),
            ("create_index (no-op)", table.create_index(&by_age(USERS))),
            ("ensure_index", table.ensure_index(&by_age_strict(USERS))),
            ("ensure_index (no-op)", table.ensure_index(&by_age(USERS))),
            ("delete_index", table.delete_index("by_age").map(|_| ())),
            ("delete_index (no-op)", table.delete_index("by_name").map(|_| ())),
            ("create_indexes", table.create_indexes::<Aged>(USERS)),
            ("create_indexes (no-op)", table.create_indexes::<Plain>(USERS)),
            ("ensure_indexes", table.ensure_indexes::<Aged>(USERS)),
            ("ensure_indexes (no-op)", table.ensure_indexes::<Plain>(USERS)),
            ("delete_indexes", table.delete_indexes::<Aged>().map(|_| ())),
            ("delete_indexes (no-op)", table.delete_indexes::<Plain>().map(|_| ())),
        ];

        for (call, refused) in calls {
            assert!(
                matches!(&refused, Err(AdbError::PermissionDenied(message)) if message == READ_ONLY),
                "{call}: {refused:?}"
            );
        }
    }

    // None of them changed the file: the registry, the entries of the index and the requirements are as they were,
    // so that ArborDb 1.0.0 still opens it.
    assert_eq!(records(&path), before);

    // The master finds `by_age` as it registered it, and no unique index refuses a third user of age 30.
    let master = ArborDb::open_with_authentication(&path, "master", "pw").unwrap();
    let table = master.open_table("t").unwrap();
    assert_eq!(table.index_def("by_age").unwrap(), Some(by_age(USERS)));
    assert!(!table.has_index("by_age_strict").unwrap());

    let w = table.write().unwrap();
    w.store("users/cy", &user(30)).unwrap();
    w.commit().unwrap();

    assert_eq!(indexed_ages(&table), [30, 30, 40]);
}

#[test]
fn an_authenticated_user_still_registers_and_drops_indexes() {
    let master = ArborDb::create_in_memory().unwrap().change_password("pw").unwrap();
    master.add_user("alice", "a", false).unwrap();

    {
        let w = master.open_table("t").unwrap().write().unwrap();
        w.store("users/ann", &user(30)).unwrap();
        w.store("users/bob", &user(40)).unwrap();
        w.commit().unwrap();
    }

    // `alice` administers nothing, and owns none of the users, yet registers and drops the indexes of the table.
    let alice = master.with_authentication("alice", "a").unwrap();
    let table = alice.open_table("t").unwrap();
    assert!(!alice.is_readonly());

    table.create_index(&by_age(USERS)).unwrap();
    assert_eq!(indexed_ages(&table), [30, 40]);

    table.ensure_indexes::<Aged>(USERS).unwrap();
    assert!(table.has_index("by_age_strict").unwrap());

    assert_eq!(table.delete_indexes::<Aged>().unwrap(), 2);
    assert!(!table.delete_index("by_age").unwrap());
}
