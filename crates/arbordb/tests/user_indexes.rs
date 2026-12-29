//! Under `permissions`, only the master user and the members of the master group manage the indexes of a table,
//! which span the values of every owner, whatever their rights.
//!
//! A user that administers nothing is refused ([`PermissionDenied`](AdbError::PermissionDenied)) by each call
//! that would register or drop an index: [`create_index`](Table::create_index), [`ensure_index`](Table::ensure_index),
//! [`delete_index`](Table::delete_index), and their counterparts for the indexes that a type declares.
//! It leaves the registry of the indexes, the entries of the index table and the requirements of the file as they were:
//! an index the user would drop stays, a unique index it would register refuses no store of the master,
//! and none tells the user a value that it may not read.
//! A call that changes no index succeeds for any user, so that an application may ensure its indexes at each start.

#![cfg(feature = "permissions")]

use std::{
    assert_matches,
    collections::BTreeMap,
    path::{Path, PathBuf},
};

use redb::{Database, ReadableDatabase, ReadableTable, TableDefinition};

use arbordb::{
    acl::{AclClass, Rights},
    index::{AIndexed, IndexColumn, IndexDef, Nulls},
    path::VPath,
    AdbError,
    AdbResult,
    ArborDb,
    Table,
};

/// A user: an age, which the indexes key.
type User = BTreeMap<String, i64>;

/// The records of a raw table, each key beside its value, in key order.
type Records<K> = Vec<(K, Vec<u8>)>;

/// The pattern of the indexed users.
const USERS: &str = "users/*";

/// The message with which a call that would register or drop an index refuses a user that administers nothing.
const MANAGERS_ONLY: &str = "managing indexes requires the master user or a master-group member";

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

/// A unique index over the ages of each child of each directory at the root:
/// it covers the users, and a directory that any user may create at the root,
/// where a value that the user stores would collide with the age of a user that it may not read.
fn probe() -> IndexDef {
    let columns = vec![IndexColumn::asc(VPath::root().child_name("age"))];

    IndexDef::new(String::from("probe"), String::from("*/*"), columns, true)
}

/// A type whose `AIndexed` impl, written by hand, declares both indexes over the users.
struct Aged;

impl AIndexed for Aged {
    fn index_defs(pattern: &str) -> Vec<IndexDef> {
        vec![by_age(pattern), by_age_strict(pattern)]
    }
}

/// A type that declares `by_age` alone, as the master registers it.
struct ByAge;

impl AIndexed for ByAge {
    fn index_defs(pattern: &str) -> Vec<IndexDef> {
        vec![by_age(pattern)]
    }
}

/// A type that declares no index.
struct Plain;

impl AIndexed for Plain {
    fn index_defs(_: &str) -> Vec<IndexDef> {
        Vec::new()
    }
}

/// A throwaway database file, which each principal opens in turn.
fn tmp_db() -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("db.redb");

    (dir, path)
}

/// The master protects a database at `path`, and adds `alice`, which belongs to no group,
/// and `sam`, a member of the super group, which lists users and groups: neither administers the database.
/// It registers `by_age` over the users, and stores two of them, `ann` (30) and `bob` (40),
/// whose ACL gives the other users no grade: only the master may read `bob`.
fn fill(path: &Path) {
    let master = ArborDb::create(path).unwrap().change_password("pw").unwrap();
    master.add_user("alice", "a", false).unwrap();
    master.add_user("sam", "s", false).unwrap();
    master.assign_user_to_group("sam", "super").unwrap();

    let table = master.open_table("t").unwrap();
    table.create_index(&by_age(USERS)).unwrap();

    let w = table.write().unwrap();
    w.store("users/ann", &user(30)).unwrap();
    w.store("users/bob", &user(40)).unwrap();
    w.set_acl("users/bob", AclClass::Other, Rights::None).unwrap();
    w.commit().unwrap();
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

/// The ages of the users that `by_age` holds, in its order, among those that the principal of `table` may read.
fn indexed_ages(table: &Table) -> Vec<i64> {
    let users = table.read().unwrap().find::<User>("by_age", &[]).unwrap();

    users.iter().map(|user| user["age"]).collect()
}

/// Each call that would register an index, or drop one, made through `table`, beside its name.
fn changes(table: &Table) -> Vec<(&'static str, AdbResult<()>)> {
    vec![
        ("create_index", table.create_index(&by_age_strict(USERS))),
        ("create_index (probe)", table.create_index(&probe())),
        ("ensure_index", table.ensure_index(&by_age_strict(USERS))),
        ("delete_index", table.delete_index("by_age").map(|_| ())),
        ("create_indexes", table.create_indexes::<Aged>(USERS)),
        ("ensure_indexes", table.ensure_indexes::<Aged>(USERS)),
        ("delete_indexes", table.delete_indexes::<Aged>().map(|_| ())),
    ]
}

#[test]
fn a_user_that_administers_nothing_neither_registers_nor_drops_an_index() {
    let (_dir, path) = tmp_db();
    fill(&path);

    let before = records(&path);
    assert_eq!(before.1.len(), 2, "the index holds an entry per user");

    // Each call that would register an index, or drop one, refuses both users,
    // whose handles may still write (`is_readonly` is false).
    for (name, password) in [("alice", "a"), ("sam", "s")] {
        let db = ArborDb::open_with_authentication(&path, name, password).unwrap();
        let table = db.open_table("t").unwrap();
        assert!(!db.is_readonly());

        for (call, refused) in changes(&table) {
            assert_matches!(
                refused,
                Err(AdbError::PermissionDenied(message)) if message == MANAGERS_ONLY,
                "{name}, {call}"
            );
        }
    }

    // None of them changed the file: the registry, the entries of the index and the requirements are as they were,
    // so that ArborDb 1.0.0 still opens it.
    assert_eq!(records(&path), before);

    // No unique index judges what `alice` stores at the root: a value of the age of `bob` tells her nothing.
    {
        let alice = ArborDb::open_with_authentication(&path, "alice", "a").unwrap();
        let w = alice.open_table("t").unwrap().write().unwrap();
        w.store("alice/probe", &user(40)).unwrap();
        w.commit().unwrap();
    }

    // The master finds `by_age` as it registered it, and none of the indexes that they would register:
    // no unique index refuses a third user of age 30.
    let master = ArborDb::open_with_authentication(&path, "master", "pw").unwrap();
    let table = master.open_table("t").unwrap();
    assert_eq!(table.index_def("by_age").unwrap(), Some(by_age(USERS)));
    assert!(!table.has_index("by_age_strict").unwrap());
    assert!(!table.has_index("probe").unwrap());

    let w = table.write().unwrap();
    w.store("users/cy", &user(30)).unwrap();
    w.commit().unwrap();

    assert_eq!(indexed_ages(&table), [30, 30, 40]);
}

#[test]
fn a_call_that_changes_no_index_succeeds_for_any_user() {
    let (_dir, path) = tmp_db();
    fill(&path);

    let before = records(&path);

    // An application of `alice` creates or ensures at each start the indexes that the master registered,
    // and drops those that it dropped: each call finds what it asks for in place, and changes nothing.
    {
        let alice = ArborDb::open_with_authentication(&path, "alice", "a").unwrap();
        let table = alice.open_table("t").unwrap();

        table.create_index(&by_age(USERS)).unwrap();
        table.create_indexes::<ByAge>(USERS).unwrap();
        table.create_indexes::<Plain>(USERS).unwrap();
        table.ensure_index(&by_age(USERS)).unwrap();
        table.ensure_indexes::<ByAge>(USERS).unwrap();
        table.ensure_indexes::<Plain>(USERS).unwrap();
        assert!(!table.delete_index("by_name").unwrap());
        assert_eq!(table.delete_indexes::<Plain>().unwrap(), 0);

        // `ensure_index` keeps the index of that name as it is, whatever the definition it is given.
        table.ensure_index(&by_age("staff/*")).unwrap();
        assert_eq!(table.index_def("by_age").unwrap(), Some(by_age(USERS)));

        // `by_age` serves her queries, which skip `bob`, whom she may not read.
        assert_eq!(indexed_ages(&table), [30]);
    }

    assert_eq!(records(&path), before);
}

#[test]
fn the_master_and_a_member_of_the_master_group_register_and_drop_indexes() {
    for (name, password) in [("master", "pw"), ("alice", "a")] {
        let (_dir, path) = tmp_db();
        fill(&path);

        // `alice` joins the master group, which manages indexes without bypassing the ACLs of the values:
        // she registers indexes over `bob` too, though she may not read him.
        let master = ArborDb::open_with_authentication(&path, "master", "pw").unwrap();
        master.assign_user_to_group("alice", "master").unwrap();
        drop(master);

        let db = ArborDb::open_with_authentication(&path, name, password).unwrap();
        let table = db.open_table("t").unwrap();

        for (call, done) in changes(&table) {
            assert!(done.is_ok(), "{name}, {call}: {done:?}");
        }

        // The calls registered `by_age_strict` and `probe`, dropped `by_age`, registered it again with `Aged`,
        // then dropped both indexes that `Aged` declares: `probe` alone stays.
        assert!(table.has_index("probe").unwrap());
        assert!(!table.has_index("by_age").unwrap());
        assert!(!table.has_index("by_age_strict").unwrap());
    }
}
