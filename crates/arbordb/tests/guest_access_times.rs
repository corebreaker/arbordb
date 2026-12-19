//! The guest of a protected database is read-only: its reads record no access time, and it persists none.
//!
//! [`ArborDb::flush_access_times`] begins a write transaction, so it refuses the guest
//! with [`PermissionDenied`](AdbError::PermissionDenied), as [`Table::write`] does, even where nothing is buffered.
//! It does so before it drains the buffer: the access times that another handle of the database buffered stay there.
//! A read of the guest records no access time, so that the guest leaves no trace of its reads in the file,
//! even where an authenticated handle that shares the database persists the access times of its own reads.

#![cfg(feature = "permissions")]

use arbordb::{
    data::Map,
    index::{IndexColumn, IndexDef},
    path::VPath,
    AdbError,
    ArborDb,
    Table,
};

use chrono::{DateTime, Utc};
use redb::{Database, ReadableDatabase, ReadableTable, TableDefinition};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    thread::sleep,
    time::Duration,
};

/// A note: a count, which the reads of the tests take.
type Note = BTreeMap<String, i64>;

/// The records of a raw table, each key beside its value, in key order.
type Records = Vec<(Vec<u8>, Vec<u8>)>;

/// The message with which [`Table::write`] refuses the guest.
const READ_ONLY: &str = "the guest user is read-only";

/// The side table of the a-nodes, as the raw engine sees it: it holds their access times.
const INODES: TableDefinition<&[u8], &[u8]> = TableDefinition::new("$inodes");

fn note(count: i64) -> Note {
    BTreeMap::from([(String::from("count"), count)])
}

/// A throwaway database file: the guest is the principal of a protected database reopened without credentials.
fn tmp_db() -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("db.redb");

    (dir, path)
}

/// Creates a protected database at `path`, whose master stores the note `notes/a`, which the index `by_count` keys.
fn protect(path: &Path) {
    let master = ArborDb::create(path).unwrap().change_password("pw").unwrap();
    let table = master.open_table("t").unwrap();

    let columns = vec![IndexColumn::asc(VPath::root().child_name("count"))];
    let def = IndexDef::new(String::from("by_count"), String::from("notes/*"), columns, false);
    table.create_index(&def).unwrap();

    let w = table.write().unwrap();
    w.store("notes/a", &note(1)).unwrap();
    w.commit().unwrap();
}

/// Every record of `$inodes` in the database file at `path`, as the raw engine reads them:
/// the timestamps of every a-node, its access time included.
fn inodes(path: &Path) -> Records {
    let db = Database::open(path).unwrap();
    let txn = db.begin_read().unwrap();
    let table = txn.open_table(INODES).unwrap();

    table
        .iter()
        .unwrap()
        .map(|row| {
            let (key, value) = row.unwrap();

            (key.value().to_vec(), value.value().to_vec())
        })
        .collect()
}

/// The access time of the note, as `table` reads it: reading a time records no access.
fn accessed(table: &Table) -> DateTime<Utc> {
    table.read().unwrap().times("notes/a").unwrap().unwrap().accessed()
}

/// Reads the note through `table` in every way that is an access for an authenticated user:
/// the value, a typed load, a scalar inside it, an accessor over it, an index query that finds it,
/// and the listing of its directory.
fn read_note(table: &Table) {
    let r = table.read().unwrap();

    assert!(r.load_value("notes/a").unwrap().is_some());
    assert_eq!(r.load::<Note>("notes/a").unwrap(), Some(note(1)));
    assert_eq!(r.get_as::<i64>("notes/a", "count").unwrap(), Some(1));

    let map: Map<'static, i64> = r.fetch("notes/a").unwrap().unwrap();
    assert_eq!(map.keys().unwrap(), ["count"]);

    assert_eq!(r.find::<Note>("by_count", &[]).unwrap(), [note(1)]);
    assert_eq!(r.ls("notes").unwrap().len(), 1);
}

#[test]
fn a_guest_records_no_access_time_and_is_refused_the_flush() {
    let (_dir, path) = tmp_db();
    protect(&path);

    let before = inodes(&path);
    sleep(Duration::from_millis(5));

    // The guest reads the note in every way, then asks to persist the access times:
    // it is refused, as `Table::write` refuses it, though its reads buffered none.
    {
        let guest = ArborDb::open(&path).unwrap();
        assert!(guest.is_readonly());

        read_note(&guest.open_table("t").unwrap());

        let refused = guest.flush_access_times();
        assert!(
            matches!(&refused, Err(AdbError::PermissionDenied(message)) if message == READ_ONLY),
            "{refused:?}"
        );
    }

    // The file is as it was: the guest stamped the time of its reads on no a-node.
    assert_eq!(inodes(&path), before);
}

#[test]
fn a_read_of_the_guest_is_no_access_even_where_an_authenticated_handle_persists_the_access_times() {
    let (_dir, path) = tmp_db();
    protect(&path);

    // One open: the guest, and the master it authenticates as, share the database and the access times it buffers.
    let guest = ArborDb::open(&path).unwrap();
    let master = guest.clone().with_authentication("master", "pw").unwrap();
    let (by_guest, by_master) = (guest.open_table("t").unwrap(), master.open_table("t").unwrap());

    let before = accessed(&by_master);
    sleep(Duration::from_millis(5));

    // The reads of the guest record nothing, which neither a flush nor a commit of the master could persist.
    read_note(&by_guest);
    master.flush_access_times().unwrap();
    assert_eq!(accessed(&by_master), before, "a flush persists no read of the guest");

    read_note(&by_guest);
    let w = by_master.write().unwrap();
    w.store("other", &note(2)).unwrap();
    w.commit().unwrap();
    assert_eq!(accessed(&by_master), before, "nor does a commit");

    // A read of the master is an access, which its flush persists.
    read_note(&by_master);
    master.flush_access_times().unwrap();
    assert!(accessed(&by_master) > before, "a read of the master is an access");
}

#[test]
fn a_flush_refused_to_the_guest_leaves_the_access_times_of_another_handle_buffered() {
    let (_dir, path) = tmp_db();
    protect(&path);

    let guest = ArborDb::open(&path).unwrap();
    let master = guest.clone().with_authentication("master", "pw").unwrap();
    let by_master = master.open_table("t").unwrap();

    let before = accessed(&by_master);
    sleep(Duration::from_millis(5));

    // The read of the master waits in the access times that the database buffers, which the guest shares:
    // the guest is refused their flush, which persists nothing.
    read_note(&by_master);

    let refused = guest.flush_access_times();
    assert!(
        matches!(&refused, Err(AdbError::PermissionDenied(message)) if message == READ_ONLY),
        "{refused:?}"
    );
    assert_eq!(
        accessed(&by_master),
        before,
        "the guest persists no access time, not even one of the master"
    );

    // The refusal took nothing away: the flush of the master persists its read.
    master.flush_access_times().unwrap();
    assert!(accessed(&by_master) > before, "the read of the master stays buffered");
}
