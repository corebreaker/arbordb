//! Batch sealing: a write transaction seals every a-node it writes when it commits — the entries its write-back cache
//! flushes, and those it wrote straight to the engine: a `store`, a copied file, any write on an indexed database —
//! and the promotion of a database that already holds many values seals every a-node written before it.
//! Each seals its a-nodes as batches, spread across threads under the `parallel` feature,
//! and every seal still verifies, through its keyed MAC for an authenticated user and its signature for a guest.
//! Before its commit, a transaction reads what it wrote as its own state, unchecked.

#![cfg(feature = "permissions")]

use arbordb::{
    acl::{AclClass, Rights},
    data::{LeafMut, Scalar},
    index::{IndexColumn, IndexDef},
    path::VPath,
    AdbError,
    ArborDb,
};

use std::{
    assert_matches,
    path::{Path, PathBuf},
};

/// How many values each test writes:
/// far more than one thread seals alone, so a batch of them is spread across threads under `parallel`.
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

/// The path of the `i`-th value under the directory `root`.
fn value_under(root: &str, i: i64) -> String {
    format!("{root}/{}", value_path(i))
}

/// The path of the extra value stored in directory `group` by a later transaction.
fn extra_path(group: i64) -> String {
    format!("group{group}/extra")
}

/// Creates a protected database at `path`, its master authenticated by the password `pw`.
fn create_protected(path: &Path) -> ArborDb {
    ArborDb::create(path).unwrap().change_password("pw").unwrap()
}

/// Stores the values `0..COUNT` in table `t` of `db`, the `i`-th at `path(i)`, in one transaction.
fn store_values_at(db: &ArborDb, path: impl Fn(i64) -> String) {
    let w = db.open_table("t").unwrap().write().unwrap();
    for i in 0..COUNT {
        w.store(path(i), &i).unwrap();
    }

    w.commit().unwrap();
}

/// Stores the values `0..COUNT` in table `t` of `db`, in one transaction.
fn store_values(db: &ArborDb) {
    store_values_at(db, value_path);
}

/// Reads every value back through `db`, each verified, and checks that the one at `path(i)` holds `expected(i)`.
fn assert_values_at(db: &ArborDb, path: impl Fn(i64) -> String, expected: impl Fn(i64) -> i64) {
    let r = db.open_table("t").unwrap().read().unwrap();
    for i in 0..COUNT {
        assert_eq!(r.load::<i64>(path(i)).unwrap(), Some(expected(i)), "value {i}");
    }
}

/// Reads every value back through `db`, each verified, and checks that the `i`-th holds `expected(i)`.
fn assert_values(db: &ArborDb, expected: impl Fn(i64) -> i64) {
    assert_values_at(db, value_path, expected);
}

/// Runs `check` on the database at `path` reopened by the master, then by a guest: with every cache empty,
/// the first verifies the MAC of each a-node it reads and the second its signature, the directories' included.
fn check_reopened(path: &Path, check: impl Fn(&ArborDb)) {
    let master = ArborDb::open_with_authentication(path, "master", "pw").unwrap();
    check(&master);
    drop(master);

    check(&ArborDb::open(path).unwrap());
}

#[test]
fn a_commit_seals_its_buffered_entries_as_one_batch_that_every_reader_verifies() {
    let (_dir, path) = tmp_db();

    {
        let master = create_protected(&path);
        store_values(&master);

        // One transaction edits every value in place and adds a file to every directory:
        // the write-back cache holds each edited file and each grown directory,
        // and the commit seals all of them as one batch.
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

    check_reopened(&path, |db| {
        assert_values(db, |i| i + COUNT);

        let r = db.open_table("t").unwrap().read().unwrap();
        for group in 0..GROUPS {
            assert_eq!(r.load::<i64>(extra_path(group)).unwrap(), Some(-group));
        }
    });
}

#[test]
fn a_commit_seals_a_bulk_load_that_every_reader_verifies() {
    let (_dir, path) = tmp_db();

    {
        // Each value is a fresh file written straight to the engine,
        // its ACL stamped at once and its tags left for the commit,
        // which seals all of them as one batch, with the directories the write-back cache holds.
        let master = create_protected(&path);
        store_values(&master);

        assert_values(&master, |i| i);
    }

    check_reopened(&path, |db| assert_values(db, |i| i));
}

#[test]
fn a_commit_seals_the_values_a_bulk_store_overwrites() {
    let (_dir, path) = tmp_db();

    {
        let master = create_protected(&path);
        store_values(&master);

        // An overwrite keeps the inode and the ACL of its file, writes the new entry straight through,
        // and leaves the old tags in place until the commit seals the new entry.
        let table = master.open_table("t").unwrap();
        let w = table.write().unwrap();
        for i in 0..COUNT {
            w.store(value_path(i), &(i + COUNT)).unwrap();
        }

        // The transaction reads each value it overwrote as its own, unchecked: the old tags do not cover it.
        assert_eq!(w.load::<i64>(value_path(7)).unwrap(), Some(7 + COUNT));
        assert_eq!(w.get_as::<i64>(value_path(8), "").unwrap(), Some(8 + COUNT));

        w.commit().unwrap();

        assert_values(&master, |i| i + COUNT);
    }

    check_reopened(&path, |db| assert_values(db, |i| i + COUNT));
}

#[test]
fn a_commit_seals_a_copied_subtree_that_every_reader_verifies() {
    let (_dir, path) = tmp_db();

    {
        let master = create_protected(&path);
        store_values_at(&master, |i| value_under("src", i));

        // The copy writes each file straight to the engine under a fresh key and buffers each directory:
        // the commit seals both, as one batch each.
        let table = master.open_table("t").unwrap();
        let w = table.write().unwrap();
        w.cp("src", "copy").unwrap();
        w.commit().unwrap();

        assert_values_at(&master, |i| value_under("copy", i), |i| i);
    }

    check_reopened(&path, |db| {
        assert_values_at(db, |i| value_under("src", i), |i| i);
        assert_values_at(db, |i| value_under("copy", i), |i| i);
    });
}

#[test]
fn an_indexed_database_seals_every_write_at_commit() {
    let (_dir, path) = tmp_db();

    {
        let master = create_protected(&path);
        let table = master.open_table("t").unwrap();

        // An index over every value turns the write-back cache off:
        // each store writes its file, and each link rewrites its directory, straight to the engine,
        // all of them sealed once, at commit.
        let def = IndexDef::new(
            String::from("by_value"),
            String::from("*/*"),
            vec![IndexColumn::asc(VPath::root())],
            false,
        );

        table.create_index(&def).unwrap();

        let w = table.write().unwrap();
        for i in 0..COUNT {
            w.store(value_path(i), &i).unwrap();
        }

        // Before the commit seals them, the transaction reads them as its own,
        // down the directories it wrote and through the index.
        assert_eq!(w.load::<i64>(value_path(7)).unwrap(), Some(7));
        assert_eq!(w.find::<i64>("by_value", &[Scalar::I64(7)]).unwrap(), vec![7]);

        // An edit writes straight to the engine too, and a value stored then edited is sealed once.
        for i in 0..COUNT {
            let value: LeafMut<'_, i64> = w.fetch_mut(value_path(i)).unwrap().unwrap();
            value.set(&(i + COUNT)).unwrap();
        }

        w.commit().unwrap();

        assert_values(&master, |i| i + COUNT);
    }

    check_reopened(&path, |db| {
        assert_values(db, |i| i + COUNT);

        let r = db.open_table("t").unwrap().read().unwrap();
        assert_eq!(
            r.find::<i64>("by_value", &[Scalar::I64(COUNT + 7)]).unwrap(),
            vec![COUNT + 7]
        );
    });
}

#[test]
fn a_transaction_seals_each_a_node_it_keeps_once_over_its_last_state() {
    let (_dir, path) = tmp_db();

    // The value the `i`-th holds once the transaction commits, or `None` if it was removed.
    let expected = |i: i64| match (i % GROUPS, i % 2) {
        (0, _) => None,
        (_, 0) => Some(i + 2 * COUNT),
        _ => Some(i + COUNT),
    };

    let check = |db: &ArborDb| {
        let r = db.open_table("t").unwrap().read().unwrap();
        for i in 0..COUNT {
            assert_eq!(r.load::<i64>(value_path(i)).unwrap(), expected(i), "value {i}");
        }

        for i in (1..COUNT).step_by(GROUPS as usize) {
            assert_eq!(
                r.load::<i64>(format!("copy/value{i}")).unwrap(),
                expected(i),
                "copy {i}"
            );
        }
    };

    {
        let master = create_protected(&path);
        let w = master.open_table("t").unwrap().write().unwrap();
        for i in 0..COUNT {
            w.store(value_path(i), &i).unwrap();
        }

        // A value stored then edited is sealed with the edit the write-back cache flushes;
        // one edited then stored again, with the entry written straight through.
        for i in 0..COUNT {
            let value: LeafMut<'_, i64> = w.fetch_mut(value_path(i)).unwrap().unwrap();
            value.set(&(i + COUNT)).unwrap();
        }

        for i in (0..COUNT).step_by(2) {
            w.store(value_path(i), &(i + 2 * COUNT)).unwrap();
        }

        // A removed a-node is not sealed, and a copy of what the transaction wrote is sealed with it.
        w.rm("group0").unwrap();
        w.cp("group1", "copy").unwrap();
        w.commit().unwrap();

        check(&master);
    }

    check_reopened(&path, check);
}

#[test]
fn a_user_owns_what_it_stores_at_once_and_its_seal_binds_the_final_acl() {
    let (_dir, path) = tmp_db();

    create_protected(&path).add_user("alice", "alice-pw", false).unwrap();

    {
        let alice = ArborDb::open_with_authentication(&path, "alice", "alice-pw").unwrap();
        let w = alice.open_table("t").unwrap().write().unwrap();
        for i in 0..COUNT {
            w.store(value_path(i), &i).unwrap();
        }

        // Each ACL landed with its value, so Alice owns each one at once:
        // she may overwrite it and change its ACL in the same transaction,
        // where a value with no ACL yet would be the master's alone.
        assert_eq!(w.owner(value_path(0)).unwrap(), Some(String::from("alice")));
        w.store(value_path(0), &-1i64).unwrap();
        w.set_acl(value_path(1), AclClass::Other, Rights::None).unwrap();
        w.commit().unwrap();
    }

    // Each value is sealed over its last entry and its final ACL: Alice verifies every MAC,
    // and a guest the signature of every value its ACL still lets others read.
    let expected = |i: i64| if i == 0 { -1 } else { i };

    let alice = ArborDb::open_with_authentication(&path, "alice", "alice-pw").unwrap();
    assert_values(&alice, expected);
    drop(alice);

    let guest = ArborDb::open(&path).unwrap();
    let r = guest.open_table("t").unwrap().read().unwrap();
    for i in (0..COUNT).filter(|&i| i != 1) {
        assert_eq!(r.load::<i64>(value_path(i)).unwrap(), Some(expected(i)), "value {i}");
    }

    assert_matches!(r.load::<i64>(value_path(1)), Err(AdbError::PermissionDenied(_)));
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

    check_reopened(&path, |db| assert_values(db, |i| i));
}
