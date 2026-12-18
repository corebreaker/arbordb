//! [`ArborDb::create`] opens the database already at its path, or creates one where the file is missing or empty.
//!
//! A database already there opens with its tables and values, as [`ArborDb::open`] opens it,
//! and a protected one as its guest, which writes nothing until it authenticates.
//! It refuses a file that holds no database, which it leaves as it is,
//! and a database that another handle holds open.

use arbordb::{data::Scalar, AdbError, ArborDb, Value};

use std::{fs, path::PathBuf};

/// A throwaway path for a database file, which no file holds yet.
fn tmp_db() -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("db.redb");

    (dir, path)
}

/// The note that the tests store: a count.
fn note(count: i64) -> Value {
    Value::Leaf(Scalar::I64(count))
}

/// Stores the note `count` through `db`, at `note` in the table `t`.
fn store_note(db: &ArborDb, count: i64) {
    let w = db.open_table("t").unwrap().write().unwrap();

    w.store_value("note", &note(count)).unwrap();
    w.commit().unwrap();
}

/// The note that `db` holds, if any.
fn load_note(db: &ArborDb) -> Option<Value> {
    db.open_table("t").unwrap().read().unwrap().load_value("note").unwrap()
}

#[test]
fn create_opens_the_database_already_at_its_path() {
    let (_dir, path) = tmp_db();
    store_note(&ArborDb::create(&path).unwrap(), 1);

    // A second create finds the table and the value of the first one, and writes over them.
    let db = ArborDb::create(&path).unwrap();
    assert!(!db.is_readonly());
    assert_eq!(db.list_tables().unwrap(), ["t"]);
    assert_eq!(load_note(&db), Some(note(1)));

    store_note(&db, 2);
    drop(db);

    // The builder's create does the same.
    let db = ArborDb::builder().create(&path).unwrap();
    assert_eq!(load_note(&db), Some(note(2)));
}

#[test]
fn create_makes_a_database_of_an_empty_file() {
    // An empty file, such as a `tempfile::NamedTempFile` leaves at its path.
    let (_dir, path) = tmp_db();
    fs::write(&path, b"").unwrap();

    let db = ArborDb::create(&path).unwrap();
    assert!(db.list_tables().unwrap().is_empty());

    store_note(&db, 1);
    assert_eq!(load_note(&db), Some(note(1)));
}

#[test]
fn create_refuses_a_file_that_holds_no_database_and_leaves_it_as_it_is() {
    let (_dir, path) = tmp_db();
    let text = b"this file holds no database";
    fs::write(&path, text).unwrap();

    let refused = ArborDb::create(&path).err();
    assert!(matches!(refused, Some(AdbError::Engine(_))), "{refused:?}");
    assert_eq!(fs::read(&path).unwrap(), text);
}

#[test]
fn create_refuses_a_database_that_another_handle_holds_open() {
    let (_dir, path) = tmp_db();
    let db = ArborDb::create(&path).unwrap();
    store_note(&db, 1);

    let refused = ArborDb::create(&path).err();
    assert!(
        matches!(&refused, Some(AdbError::Engine(source)) if source.to_string().contains("Database already open")),
        "{refused:?}"
    );

    // The handle that holds it open still reads and writes it.
    store_note(&db, 2);
    assert_eq!(load_note(&db), Some(note(2)));
}

#[cfg(feature = "permissions")]
#[test]
fn create_opens_a_protected_database_as_its_guest() {
    let (_dir, path) = tmp_db();
    let master = ArborDb::create(&path).unwrap().change_password("pw").unwrap();
    store_note(&master, 1);
    drop(master);

    // The second create hands out the guest of the database, which reads the note, but writes nothing,
    // and has no password to change: `create(path)?.change_password(pw)?` promotes a new database alone.
    let guest = ArborDb::create(&path).unwrap();
    assert!(guest.is_protected().unwrap());
    assert_eq!(guest.current_user(), Some("guest"));
    assert!(guest.is_readonly());
    assert_eq!(load_note(&guest), Some(note(1)));

    let write = guest.open_table("t").unwrap().write().map(|_| ());
    assert!(matches!(write, Err(AdbError::PermissionDenied(_))), "{write:?}");

    let promoted = guest.clone().change_password("new").map(|_| ());
    assert!(matches!(promoted, Err(AdbError::PermissionDenied(_))), "{promoted:?}");

    // Once authenticated, the master writes it.
    let master = guest.with_authentication("master", "pw").unwrap();
    assert!(!master.is_readonly());

    store_note(&master, 2);
    assert_eq!(load_note(&master), Some(note(2)));
}
