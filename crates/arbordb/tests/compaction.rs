//! [`ArborDb::compact`] gives the free space of a database file back to the system.
//!
//! It changes nothing that the database holds, and returns whether the file is now shorter.
//! It needs the database to itself: a transaction that is open refuses it ([`AdbError::TransactionInProgress`]),
//! whichever handle of the database began it, where the handles and the tables themselves stay open,
//! and serve on once it returns. A database kept in memory has no file, and none to shorten.
//!
//! Under `permissions`, only the master user and the members of the master group compact a protected database.

use std::{
    assert_matches,
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
    thread,
};

use redb::{Database, Key, ReadTransaction, ReadableDatabase, ReadableTable, TableDefinition, TableHandle};

use arbordb::{
    data::Leaf,
    index::{IndexColumn, IndexDef},
    path::VPath,
    AdbError,
    ArborDb,
    Durability,
    Table,
};

#[cfg(feature = "permissions")]
use arbordb::{
    acl::{AclClass, Rights},
    AdbResult,
};

/// A note: a rank, which an index keys.
type Note = BTreeMap<String, i64>;

/// The rows of a table, each key beside its value, in key order.
type Rows = Vec<(Vec<u8>, Vec<u8>)>;

/// How many bytes a draft takes.
const DRAFT: usize = 100_000;

fn note(rank: i64) -> Note {
    BTreeMap::from([(String::from("rank"), rank)])
}

/// The draft number `n`: a text that no other draft holds.
fn draft(n: usize) -> String {
    let mut text = format!("draft {n:04}, ").repeat(DRAFT / 12 + 1);
    text.truncate(DRAFT);

    text
}

/// A throwaway path for a database file.
fn tmp_db() -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("db.redb");

    (dir, path)
}

/// How many bytes the file at `path` takes.
fn length(path: &Path) -> u64 {
    fs::metadata(path).unwrap().len()
}

/// Stores 40 drafts through `table`, then removes four of every five: 8 are left, all along the file.
fn thin(table: &Table) {
    let w = table.write().unwrap();
    for n in 0..40 {
        w.store(format!("drafts/{n}"), &draft(n)).unwrap();
    }
    w.commit().unwrap();

    let w = table.write().unwrap();
    for n in (0..40).filter(|n| n % 5 != 0) {
        w.rm(format!("drafts/{n}")).unwrap();
    }
    w.commit().unwrap();
}

/// Checks that `table` holds what [`thin`] leaves, and nothing else among the drafts.
fn assert_thinned(table: &Table) {
    let r = table.read().unwrap();
    assert_eq!(r.ls("drafts").unwrap().len(), 8);

    for n in (0..40).step_by(5) {
        assert_eq!(r.load(format!("drafts/{n}")).unwrap(), Some(draft(n)), "draft {n}");
    }
}

/// Every row that the database file at `path` holds, as the raw engine reads it, by the name of its table:
/// the values, the entries of the indexes, and what ArborDb records of both.
fn rows(path: &Path) -> BTreeMap<String, Rows> {
    fn of<K: Key + 'static>(txn: &ReadTransaction, name: &str) -> Rows {
        let table = txn.open_table(TableDefinition::<K, &[u8]>::new(name)).unwrap();

        table
            .iter()
            .unwrap()
            .map(|row| {
                let (key, value) = row.unwrap();

                (K::as_bytes(&key.value()).as_ref().to_vec(), value.value().to_vec())
            })
            .collect()
    }

    let db = Database::open(path).unwrap();
    let txn = db.begin_read().unwrap();

    txn.list_tables()
        .unwrap()
        .map(|table| {
            let name = table.name();
            let rows = match name {
                "$metadata" => of::<&str>(&txn, name),
                "$index" | "$inodes" => of::<&[u8]>(&txn, name),
                _ => of::<u128>(&txn, name),
            };

            (String::from(name), rows)
        })
        .collect()
}

#[test]
fn a_compaction_gives_back_the_space_of_the_removed_values() {
    let (_dir, path) = tmp_db();
    let db = ArborDb::create(&path).unwrap();
    let table = db.open_table("t").unwrap();

    // The file keeps the space of the drafts that are removed.
    thin(&table);
    assert!(length(&path) > 3_000_000, "{} bytes", length(&path));

    assert!(db.compact().unwrap());
    let compact = length(&path);
    assert!(compact < 1_500_000, "{compact} bytes");
    assert_thinned(&table);

    // One call does all that can be done.
    assert!(!db.compact().unwrap());
    assert_eq!(length(&path), compact);

    // The database opens again as it was.
    drop((db, table));
    assert_thinned(&ArborDb::open(&path).unwrap().open_table("t").unwrap());
}

#[test]
fn a_compaction_gives_back_the_space_that_a_bulk_load_leaves_free() {
    let (_dir, path) = tmp_db();
    let db = ArborDb::create(&path).unwrap();
    let table = db.open_table("t").unwrap();

    let w = table.write().unwrap();
    for n in 0..8_000 {
        w.store(format!("notes/{}/{n}", n % 10), &note(n)).unwrap();
    }
    w.commit().unwrap();

    // The load leaves room at the end of the file, and in its pages too: as they are, these take 1.7 MB.
    assert!(db.compact().unwrap());
    assert!(length(&path) < 1_500_000, "{} bytes", length(&path));

    let r = table.read().unwrap();
    for n in 0..8_000 {
        assert_eq!(r.load(format!("notes/{}/{n}", n % 10)).unwrap(), Some(note(n)));
    }
}

/// The engine tells whether it moved any page, which says little of the file: it often moves some, and frees nothing,
/// or cuts the free end of the file, and moves none.
#[test]
fn a_compaction_returns_whether_the_file_is_shorter() {
    /// A generator of numbers, a splitmix64: it draws the same ones each time.
    struct Numbers(u64);

    impl Numbers {
        /// The next number, below `limit`.
        fn below(&mut self, limit: usize) -> usize {
            self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);

            let mut drawn = self.0;
            drawn = (drawn ^ (drawn >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
            drawn = (drawn ^ (drawn >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);

            ((drawn ^ (drawn >> 31)) % limit as u64) as usize
        }
    }

    let (_dir, path) = tmp_db();
    let db = ArborDb::create(&path).unwrap();
    let table = db.open_table("t").unwrap();

    // The file of a new database has free space already.
    db.compact().unwrap();

    let mut numbers = Numbers(9);
    let mut shorter = 0;

    for round in 0..60 {
        // None to three transactions, each of which stores or removes up to three values of any size up to 64 KiB.
        let transactions = numbers.below(4);
        for _ in 0..transactions {
            let w = table.write().unwrap().with_durability(Durability::None);
            for _ in 0..=numbers.below(3) {
                let path = format!("v{}", numbers.below(12));

                if numbers.below(3) == 0 {
                    w.rm(path).unwrap();
                } else {
                    w.store(path, &"x".repeat(1 << (6 + numbers.below(11)))).unwrap();
                }
            }
            w.commit().unwrap();
        }

        let before = length(&path);
        let answer = db.compact().unwrap();
        let after = length(&path);

        assert!(after <= before, "round {round}: {before} bytes, then {after}");
        assert_eq!(answer, after < before, "round {round}: {before} bytes, then {after}");

        // One call does all that can be done: where nothing was written since, the next one finds nothing more.
        assert!(
            !answer || transactions > 0,
            "round {round}: {before} bytes, then {after}"
        );
        shorter += usize::from(answer);
    }

    // The rounds hold both answers.
    assert!((5..55).contains(&shorter), "{shorter} rounds of 60");
}

#[test]
fn a_compaction_changes_no_row_of_the_database() {
    /// Checks a database that `create` creates, and that `open` opens again.
    fn check(create: impl Fn(&Path) -> ArborDb, open: impl Fn(&Path) -> ArborDb) {
        let (_dir, path) = tmp_db();

        {
            // Values of every size in two tables, one of which has an index.
            let db = create(&path);
            let table = db.open_table("t").unwrap();
            let columns = vec![IndexColumn::asc(VPath::root().child_name("rank"))];
            let by_rank = IndexDef::new(String::from("by_rank"), String::from("notes/*"), columns, false);
            table.create_index(&by_rank).unwrap();

            thin(&table);
            thin(&db.open_table("u").unwrap());

            let w = table.write().unwrap();
            for n in 0..500 {
                w.store(format!("notes/{n}"), &note(n % 7)).unwrap();
            }
            w.commit().unwrap();

            let w = table.write().unwrap();
            for n in (0..500).filter(|n| n % 3 != 0) {
                w.rm(format!("notes/{n}")).unwrap();
            }
            w.mv("drafts/5", "kept/draft").unwrap();
            w.commit().unwrap();
        }

        let before = rows(&path);
        assert!(open(&path).compact().unwrap());
        assert_eq!(rows(&path), before);

        // So each read answers as before, by a path or by the index, whose rows are in step with the values.
        let db = open(&path);
        let table = db.open_table("t").unwrap();
        assert!(table.check_index("by_rank").unwrap().is_sound());

        let r = table.read().unwrap();
        assert_eq!(r.load("notes/3").unwrap(), Some(note(3)));
        assert_eq!(r.load("kept/draft").unwrap(), Some(draft(5)));
        assert_eq!(r.query("by_rank").count().unwrap(), 167);
        assert_thinned(&db.open_table("u").unwrap());
    }

    check(
        |path| ArborDb::create(path).unwrap(),
        |path| ArborDb::open(path).unwrap(),
    );

    // Under `permissions`, a protected one keeps the seal, the owner and the ACL of each a-node as well.
    #[cfg(feature = "permissions")]
    check(
        |path| ArborDb::create(path).unwrap().change_password("pw").unwrap(),
        |path| ArborDb::open_with_authentication(path, "master", "pw").unwrap(),
    );
}

#[test]
fn a_transaction_that_is_open_refuses_a_compaction() {
    let (_dir, path) = tmp_db();
    let db = ArborDb::create(&path).unwrap();
    let table = db.open_table("t").unwrap();
    thin(&table);

    let assert_refused = |transaction: &str| {
        let before = length(&path);

        assert_matches!(db.compact(), Err(AdbError::TransactionInProgress), "{transaction}");
        assert_eq!(length(&path), before, "{transaction}");
    };

    // A snapshot, which reads on.
    let r = table.read().unwrap();
    assert_refused("a snapshot");
    assert_eq!(r.load("drafts/5").unwrap(), Some(draft(5)));
    drop(r);

    // One of another table, that another handle of the database began.
    let r = db.clone().open_table("other").unwrap().read().unwrap();
    assert_refused("a snapshot of another handle");
    drop(r);

    // A writer, before it writes and after, whose commit then goes through.
    let w = table.write().unwrap();
    assert_refused("a writer");
    w.store("late", &note(1)).unwrap();
    assert_refused("a writer that stored a value");
    w.commit().unwrap();

    // One of several transactions is enough.
    let first = table.read().unwrap();
    let last = table.read().unwrap();
    drop(first);
    assert_refused("the last of two snapshots");
    drop(last);

    // An accessor holds its own copy of the value, and no transaction.
    let rank: Leaf<'static, i64> = {
        let w = table.write().unwrap();
        w.store::<i64>("rank", &3).unwrap();
        w.commit().unwrap();

        table.read().unwrap().fetch("rank").unwrap().unwrap()
    };

    assert!(db.compact().unwrap());
    assert_eq!(rank.get().unwrap(), 3);
    assert_eq!(table.read().unwrap().load("late").unwrap(), Some(note(1)));
    assert_thinned(&table);
}

#[test]
fn the_handles_and_the_tables_serve_on_after_a_compaction() {
    let (_dir, path) = tmp_db();
    let db = ArborDb::create(&path).unwrap();
    let clone = db.clone();
    let table = db.open_table("t").unwrap();
    let other = clone.open_table("t").unwrap();

    thin(&table);
    let w = table.write().unwrap();
    for n in 0..100 {
        w.store(format!("notes/{n}"), &note(n)).unwrap();
    }
    w.commit().unwrap();

    // The caches hold some of the notes, which are small, by the time that the compaction moves them.
    let r = table.read().unwrap();
    for n in 0..50 {
        assert_eq!(r.load(format!("notes/{n}")).unwrap(), Some(note(n)));
    }
    drop(r);

    assert!(clone.compact().unwrap());

    for table in [&table, &other] {
        let r = table.read().unwrap();
        for n in 0..100 {
            assert_eq!(r.load(format!("notes/{n}")).unwrap(), Some(note(n)));
        }
        drop(r);

        assert_thinned(table);
    }

    // A write takes the place of a note that the caches hold.
    let w = other.write().unwrap();
    w.store("notes/7", &note(700)).unwrap();
    w.rm("notes/8").unwrap();
    w.commit().unwrap();

    let r = table.read().unwrap();
    assert_eq!(r.load("notes/7").unwrap(), Some(note(700)));
    assert_eq!(r.load::<Note>("notes/8").unwrap(), None);
}

/// Two writers count together, and each reads what the other wrote, while a third thread compacts the database
/// wherever they leave it alone.
#[test]
fn the_transactions_of_other_threads_lose_nothing_to_a_compaction() {
    const WRITES: i64 = 40;

    let (_dir, path) = tmp_db();
    let db = ArborDb::create(&path).unwrap();
    let table = db.open_table("t").unwrap();

    thread::scope(|scope| {
        let writers = [1, 2].map(|writer| {
            let table = table.clone();

            scope.spawn(move || {
                for n in 0..WRITES {
                    let w = table.write().unwrap().with_durability(Durability::None);
                    let count = w.load::<i64>("count").unwrap().unwrap_or_default();
                    w.store("count", &(count + 1)).unwrap();
                    w.store(format!("notes/{writer}"), &note(n)).unwrap();
                    w.store("filler", &"x".repeat(1 << (6 + n % 11))).unwrap();
                    w.commit().unwrap();

                    let r = table.read().unwrap();
                    assert!(r.load::<i64>("count").unwrap() > Some(count));
                    assert_eq!(r.load(format!("notes/{writer}")).unwrap(), Some(note(n)));
                }
            })
        });

        while !writers.iter().all(|writer| writer.is_finished()) {
            assert_matches!(db.compact(), Ok(_) | Err(AdbError::TransactionInProgress));
            thread::yield_now();
        }
    });

    db.compact().unwrap();
    assert_eq!(table.read().unwrap().load("count").unwrap(), Some(2 * WRITES));
}

#[test]
fn a_database_in_memory_has_no_file_to_shorten() {
    let db = ArborDb::create_in_memory().unwrap();
    let table = db.open_table("t").unwrap();
    thin(&table);

    let r = table.read().unwrap();
    assert_matches!(db.compact(), Err(AdbError::TransactionInProgress));
    drop(r);

    assert!(!db.compact().unwrap());
    assert_thinned(&table);
}

#[cfg(feature = "permissions")]
#[test]
fn only_the_administrators_compact_a_protected_database() {
    /// Whether `result` is a refusal with exactly `message`.
    fn refused(result: AdbResult<bool>, message: &str) -> bool {
        matches!(result, Err(AdbError::PermissionDenied(got)) if got == message)
    }

    const ADMINS_ONLY: &str = "compacting a database requires the master user or a master-group member";
    const GUEST_READ_ONLY: &str = "the guest user is read-only";

    let (_dir, path) = tmp_db();
    let master = ArborDb::create(&path).unwrap().change_password("pw").unwrap();

    // `alice` belongs to no group, `sam` to the super group, which lists the users, and `max` to the master group.
    for (name, group) in [("alice", None), ("sam", Some("super")), ("max", Some("master"))] {
        master.add_user(name, name, false).unwrap();
        if let Some(group) = group {
            master.assign_user_to_group(name, group).unwrap();
        }
    }

    let [alice, sam, max] = ["alice", "sam", "max"].map(|name| master.clone().with_authentication(name, name).unwrap());

    // `max` compacts the values of every owner, `secret` included, which only the master may read.
    let table = master.open_table("t").unwrap();
    thin(&table);
    let w = table.write().unwrap();
    w.store("secret", &note(1)).unwrap();
    w.set_acl("secret", AclClass::Other, Rights::None).unwrap();
    w.commit().unwrap();

    let before = length(&path);
    for db in [&alice, &sam] {
        assert!(!db.is_readonly());
        assert!(refused(db.compact(), ADMINS_ONLY));
    }

    // The right comes first, whatever transaction is open.
    let r = table.read().unwrap();
    assert!(refused(alice.compact(), ADMINS_ONLY));
    assert_matches!(max.compact(), Err(AdbError::TransactionInProgress));
    drop(r);
    assert_eq!(length(&path), before);

    assert!(max.compact().unwrap());
    assert!(length(&path) < before);
    assert!(!master.compact().unwrap());

    // Each a-node keeps its seal, which the guest verifies as well, and its ACL.
    assert_thinned(&table);
    let r = max.open_table("t").unwrap().read().unwrap();
    assert_matches!(r.load::<Note>("secret"), Err(AdbError::PermissionDenied(_)));
    drop((r, table, master, alice, sam, max));

    let guest = ArborDb::open(&path).unwrap();
    assert!(refused(guest.compact(), GUEST_READ_ONLY));
    assert_thinned(&guest.open_table("t").unwrap());
}
