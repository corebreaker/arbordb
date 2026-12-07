//! Batch sealing: a commit that flushes many buffered entries, and the promotion of a database that already holds many
//! values, each seal every a-node they write as one batch — spread across threads under the `parallel` feature —
//! and every seal still verifies, through its keyed MAC for an authenticated user and its signature for a guest.

#![cfg(feature = "permissions")]

use arbordb::{data::LeafMut, ArborDb};
use std::path::PathBuf;

/// How many values each test writes: far more than one thread seals alone, so a batch of them is spread across
/// threads under `parallel`.
const COUNT: i64 = 200;

/// How many directories the values are spread over.
const GROUPS: i64 = 4;

fn tmp_db() -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("db.redb");

    (dir, path)
}

/// The path of the `i`-th value.
fn value_path(i: i64) -> String {
    format!("group{}/value{i}", i % GROUPS)
}

/// The path of the extra value stored in directory `group` by a later transaction.
fn extra_path(group: i64) -> String {
    format!("group{group}/extra")
}

/// Stores the values `0..COUNT` in table `t` of `db`, in one transaction.
fn store_values(db: &ArborDb) {
    let w = db.open_table("t").unwrap().write().unwrap();
    for i in 0..COUNT {
        w.store(value_path(i), &i).unwrap();
    }

    w.commit().unwrap();
}

/// Reads every value back through `db`, each verified, and checks that the `i`-th holds `expected(i)`.
fn assert_values(db: &ArborDb, expected: impl Fn(i64) -> i64) {
    let r = db.open_table("t").unwrap().read().unwrap();
    for i in 0..COUNT {
        assert_eq!(r.load::<i64>(value_path(i)).unwrap(), Some(expected(i)), "value {i}");
    }
}

#[test]
fn a_commit_seals_its_buffered_entries_as_one_batch_that_every_reader_verifies() {
    let (_dir, path) = tmp_db();

    {
        let master = ArborDb::create(&path).unwrap().change_password("pw").unwrap();
        store_values(&master);

        // One transaction edits every value in place and adds a file to every directory: the write-back cache holds
        // each edited file and each grown directory, and the commit seals all of them as one batch.
        let table = master.open_table("t").unwrap();
        let w = table.write().unwrap();
        for i in 0..COUNT {
            let value: LeafMut<'_, i64> = w.fetch_mut(value_path(i)).unwrap().unwrap();
            value.set(&(i + COUNT)).unwrap();
        }

        for group in 0..GROUPS {
            w.store(extra_path(group), &-group).unwrap();
        }

        w.commit().unwrap();

        // The writing handle verifies each value's MAC.
        assert_values(&master, |i| i + COUNT);
    }

    // Reopened, with every cache empty, an authenticated user verifies each MAC and a guest each signature,
    // the directories' included.
    let master = ArborDb::open_with_authentication(&path, "master", "pw").unwrap();
    assert_values(&master, |i| i + COUNT);
    drop(master);

    let guest = ArborDb::open(&path).unwrap();
    assert_values(&guest, |i| i + COUNT);

    let r = guest.open_table("t").unwrap().read().unwrap();
    for group in 0..GROUPS {
        assert_eq!(r.load::<i64>(extra_path(group)).unwrap(), Some(-group));
    }
}

#[test]
fn a_promotion_seals_every_a_node_written_before_it_as_one_batch() {
    let (_dir, path) = tmp_db();

    {
        let db = ArborDb::create(&path).unwrap();
        store_values(&db);

        // The promotion back-fills an ACL and both tags on every a-node already there.
        let master = db.change_password("pw").unwrap();
        assert_values(&master, |i| i);
    }

    let master = ArborDb::open_with_authentication(&path, "master", "pw").unwrap();
    assert_values(&master, |i| i);
    drop(master);

    assert_values(&ArborDb::open(&path).unwrap(), |i| i);
}
