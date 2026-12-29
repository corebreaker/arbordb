//! [`ArborDb::delete_table`] takes a table away, whatever it holds: its values, their times, its indexes and their
//! entries. The other tables stay as they are, and the name is free for another table to take.
//!
//! Each call through a handle that led to the table then fails with [`TableNotFound`](AdbError::TableNotFound):
//! none brings the table back, nor leads to another one that takes its name.
//! A snapshot begun before the deletion reads on.

mod raw_tables;

use std::{
    assert_matches,
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Path, PathBuf},
    sync::atomic::{AtomicI64, Ordering},
    thread,
};

use redb::{Database, ReadableTable, TableDefinition};

use arbordb::{
    data::Scalar,
    index::{AIndexed, IndexColumn, IndexDef},
    path::VPath,
    txn::ReadTxn,
    AdbError,
    AdbResult,
    ArborDb,
    Durability,
    Table,
};

use raw_tables::{contents, names_record, required_features, Rows, NAMES};

/// A user: an age, which the indexes key.
type User = BTreeMap<String, i64>;

/// The pattern of the indexed users.
const USERS: &str = "users/*";

/// A type that declares the index `by_age`.
struct Users;

impl AIndexed for Users {
    fn index_defs(pattern: &str) -> Vec<IndexDef> {
        vec![index("by_age", pattern)]
    }
}

/// A type that declares no index.
struct Plain;

impl AIndexed for Plain {
    fn index_defs(_: &str) -> Vec<IndexDef> {
        Vec::new()
    }
}

/// The index `name` over the ages of the users that `pattern` selects.
fn index(name: &str, pattern: &str) -> IndexDef {
    let columns = vec![IndexColumn::asc(VPath::root().child_name("age"))];

    IndexDef::new(String::from(name), String::from(pattern), columns, false)
}

fn user(age: i64) -> User {
    BTreeMap::from([(String::from("age"), age)])
}

/// A throwaway path for a database file.
fn tmp_db() -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("db.redb");

    (dir, path)
}

/// Stores in the table `name` of `db` the users `users/ann` and `users/bob`, which two indexes key,
/// and a directory `notes`, which holds another one.
fn fill(db: &ArborDb, name: &str) -> Table {
    let table = db.open_table(name).unwrap();
    for index in [index("by_age", USERS), index("by_age_again", USERS)] {
        table.create_index(&index).unwrap();
    }

    let w = table.write().unwrap();
    w.store("users/ann", &user(41)).unwrap();
    w.store("users/bob", &user(30)).unwrap();
    w.mkdir("notes/old").unwrap();
    w.commit().unwrap();

    table
}

/// Checks that `r` reads what [`fill`] stored.
#[track_caller]
fn assert_filled(r: &ReadTxn) {
    assert_eq!(r.ls("").unwrap().len(), 2);
    assert_eq!(r.ls("notes").unwrap().len(), 1);
    assert_eq!(r.load("users/ann").unwrap(), Some(user(41)));

    for index in ["by_age", "by_age_again"] {
        assert_eq!(r.find::<User>(index, &[]).unwrap(), [user(30), user(41)]);
    }
}

/// Whether `result` is the failure of a call through a handle whose table, last named `name`, was deleted.
fn is_not_found<T>(result: AdbResult<T>, name: &str) -> bool {
    matches!(result, Err(AdbError::TableNotFound { table }) if table == name)
}

/// Every call of a table, each beside its name.
fn calls(table: &Table) -> Vec<(&'static str, AdbResult<()>)> {
    let by_age = index("by_age", USERS);

    vec![
        ("read", table.read().map(drop)),
        ("write", table.write().map(drop)),
        ("create_index", table.create_index(&by_age)),
        ("ensure_index", table.ensure_index(&by_age)),
        ("create_indexes", table.create_indexes::<Users>(USERS)),
        ("ensure_indexes", table.ensure_indexes::<Users>(USERS)),
        ("create_indexes (none)", table.create_indexes::<Plain>(USERS)),
        ("ensure_indexes (none)", table.ensure_indexes::<Plain>(USERS)),
        ("index_def", table.index_def("by_age").map(drop)),
        ("has_index", table.has_index("by_age").map(drop)),
        ("check_index", table.check_index("by_age").map(drop)),
        ("check_indexes", table.check_indexes().map(drop)),
        ("repair_index", table.repair_index("by_age").map(drop)),
        ("delete_index", table.delete_index("by_age").map(drop)),
        ("delete_indexes", table.delete_indexes::<Users>().map(drop)),
        ("delete_indexes (none)", table.delete_indexes::<Plain>().map(drop)),
    ]
}

#[test]
fn a_deletion_takes_all_that_the_file_holds_of_the_table_and_nothing_else() {
    let (_dir, path) = tmp_db();
    {
        // The name of the one starts, or ends, that of the others.
        let db = ArborDb::create(&path).unwrap();
        for name in ["user", "users", "users2", "s"] {
            fill(&db, name);
        }
    }
    let before = contents(&path);
    let required = required_features(&path);

    assert!(ArborDb::open(&path).unwrap().delete_table("users").unwrap());
    let after = contents(&path);

    // The table is gone, and no other one changed.
    for (name, rows) in &before {
        match name.as_str() {
            "users" => assert!(!after.contains_key(name)),
            "$metadata" | "$index" | "$inodes" => {}
            _ => assert_eq!(&after[name], rows, "{name}"),
        }
    }

    // Each of its a-nodes had an inode, keyed by the length of its name, then its name, then the key of the a-node.
    if cfg!(feature = "entry-timestamps") {
        let head = [&[0, 0, 0, 5], "users".as_bytes()].concat();
        let (gone, left): (Vec<_>, Vec<_>) = before["$inodes"].iter().partition(|(key, _)| key.starts_with(&head));

        assert_eq!(gone.len(), before["users"].len());
        assert!(after["$inodes"].iter().eq(left));
    }

    // Two rows are gone of each of its two indexes, which their first bytes tell.
    let id = |row: &[u8]| u32::from_be_bytes(row[..4].try_into().unwrap());
    let ids = |rows: &Rows| rows.keys().map(|row| id(row)).collect::<BTreeSet<_>>();
    let [had, has] = [&before["$index"], &after["$index"]].map(ids);
    let gone: BTreeSet<u32> = had.difference(&has).copied().collect();
    assert_eq!((had.len(), gone.len()), (8, 2));

    let left = before["$index"].iter().filter(|(row, _)| !gone.contains(&id(row)));
    assert!(after["$index"].iter().eq(left));

    // The database records that no table takes its identifier again.
    assert_eq!(after["$metadata"][NAMES.as_bytes()], names_record(0, &[]));
    assert_eq!(
        required_features(&path),
        [required.as_slice(), &[String::from("table-names")]].concat()
    );

    let db = ArborDb::open(&path).unwrap();
    assert_eq!(db.list_tables().unwrap(), ["s", "user", "users2"]);
    for name in ["s", "user", "users2"] {
        let table = db.open_table(name).unwrap();
        assert_filled(&table.read().unwrap());
        assert!(table.check_indexes().unwrap().iter().all(|report| report.is_sound()));
    }
}

#[test]
fn a_deletion_of_no_table_changes_nothing() {
    let (_dir, path) = tmp_db();
    fill(&ArborDb::create(&path).unwrap(), "t");
    let before = contents(&path);

    {
        let db = ArborDb::open(&path).unwrap();
        assert!(!db.delete_table("users").unwrap());

        // A table that was opened, and never written to, is none yet: the handle still waits for one.
        let users = db.open_table("users").unwrap();
        assert!(!db.delete_table("users").unwrap());
        assert!(users.read().unwrap().ls("").unwrap().is_empty());

        for name in ["", "$metadata", "$index", "$table-0", "$none"] {
            assert_matches!(db.delete_table(name), Err(AdbError::InvalidTableName(_)), "{name}");
        }
    }
    assert_eq!(contents(&path), before);

    let db = ArborDb::open(&path).unwrap();
    let users = db.open_table("users").unwrap();
    assert!(!db.delete_table("users").unwrap());

    let w = users.write().unwrap();
    w.store("ann", &user(41)).unwrap();
    w.commit().unwrap();
    assert_eq!(db.list_tables().unwrap(), ["t", "users"]);
}

#[test]
fn each_call_of_a_handle_on_a_deleted_table_fails_and_none_brings_it_back() {
    let db = ArborDb::create_in_memory().unwrap();
    let other = fill(&db, "other");

    // Each of them led to the table: one from its creation on, and one from its rename on.
    let table = fill(&db, "users");
    let clone = table.clone();
    let waiting = db.open_table("people").unwrap();
    db.rename_table("users", "people").unwrap();
    let handles = [&table, &clone, &waiting];

    for handle in handles {
        for (call, result) in calls(handle) {
            assert_matches!(result, Ok(()), "{call}, before");
        }
    }
    fill(&db, "people");

    assert!(db.delete_table("people").unwrap());
    let assert_gone = |case: &str| {
        for handle in handles {
            for (call, result) in calls(handle) {
                assert!(is_not_found(result, "people"), "{call}, {case}");
            }
            assert_eq!(handle.name(), "people");
        }
    };
    assert_gone("deleted");
    assert_eq!(db.list_tables().unwrap(), ["other"]);

    // None of them waits for the writer that lives, which would never end.
    let w = other.write().unwrap();
    assert_gone("a writer lives");
    drop(w);

    // Another table takes the name: they do not lead to it, whatever name it takes afterwards.
    let people = fill(&db, "people");
    assert_gone("another table has its name");
    assert_filled(&people.read().unwrap());

    db.rename_table("people", "users").unwrap();
    assert_gone("another table had its name");
    assert!(db.delete_table("users").unwrap());
    assert_gone("another table is deleted");
    assert!(is_not_found(people.read(), "users"));

    assert_eq!(db.list_tables().unwrap(), ["other"]);
    assert_filled(&other.read().unwrap());
}

#[test]
fn a_new_table_takes_the_name_of_a_deleted_one_and_starts_empty() {
    let (_dir, path) = tmp_db();

    for round in 0..3 {
        {
            let db = ArborDb::create(&path).unwrap();
            assert!(db.list_tables().unwrap().is_empty());

            let table = db.open_table("users").unwrap();
            assert!(table.read().unwrap().ls("").unwrap().is_empty());
            assert!(table.check_indexes().unwrap().is_empty());
            fill(&db, "users");
            assert_filled(&table.read().unwrap());
        }

        // The first one has its name for identifier, and each one after it a number that none had before.
        let id = match round {
            0 => String::from("users"),
            _ => format!("$table-{}", round - 1),
        };
        assert!(contents(&path).contains_key(&id), "{id}");

        let db = ArborDb::open(&path).unwrap();
        assert_filled(&db.open_table("users").unwrap().read().unwrap());
        assert!(db.delete_table("users").unwrap());
        assert!(!db.delete_table("users").unwrap());
    }

    // Nothing is left of any of them.
    let raw = contents(&path);
    assert!(
        raw.keys()
            .all(|name| name.starts_with('$') && !name.starts_with("$table"))
    );
    assert!(raw["$index"].is_empty());
    assert!(raw.get("$inodes").is_none_or(|inodes| inodes.is_empty()));
    assert_eq!(raw["$metadata"][NAMES.as_bytes()], names_record(2, &[]));
}

#[test]
fn a_snapshot_reads_on_once_its_table_is_deleted() {
    let db = ArborDb::create_in_memory().unwrap();
    let table = fill(&db, "users");

    // The one read all that it reads again, and the other one nothing yet.
    let [warm, cold] = [(); 2].map(|()| table.read().unwrap());
    assert_filled(&warm);

    assert!(db.delete_table("users").unwrap());
    fill(&db, "users");
    let w = db.open_table("users").unwrap().write().unwrap();
    w.rm("users").unwrap();
    w.commit().unwrap();

    assert_filled(&warm);
    assert_filled(&cold);
}

#[test]
fn a_deletion_is_one_transaction_that_waits_for_the_writer_that_lives() {
    let db = ArborDb::create_in_memory().unwrap();
    let table = fill(&db, "users");

    let w = table.write().unwrap();
    w.store("users/cid", &user(35)).unwrap();

    thread::scope(|scope| {
        let deletion = scope.spawn(|| db.delete_table("users"));

        // Were the deletion not to wait, the store would write in a table that is gone.
        w.store("users/dan", &user(36)).unwrap();
        w.commit().unwrap();

        assert!(deletion.join().unwrap().unwrap());
    });

    assert!(is_not_found(table.read(), "users"));
    assert!(db.list_tables().unwrap().is_empty());
}

/// A deletion decodes nothing of what the table holds: neither a value, nor a directory.
#[test]
fn a_damaged_table_is_deleted() {
    let (_dir, path) = tmp_db();
    {
        let db = ArborDb::create(&path).unwrap();
        fill(&db, "users");
        fill(&db, "other");
    }

    {
        let db = Database::open(&path).unwrap();
        let txn = db.begin_write().unwrap();
        {
            let mut data = txn.open_table(TableDefinition::<u128, &[u8]>::new("users")).unwrap();
            let akeys: Vec<u128> = data.iter().unwrap().map(|row| row.unwrap().0.value()).collect();
            for akey in akeys {
                data.insert(akey, [0xff; 9].as_slice()).unwrap();
            }
        }
        txn.commit().unwrap();
    }

    {
        let db = ArborDb::open(&path).unwrap();
        let table = db.open_table("users").unwrap();
        assert_matches!(
            table.read().unwrap().load::<User>("users/ann"),
            Err(AdbError::Corrupt(_))
        );

        assert!(db.delete_table("users").unwrap());
        assert_eq!(db.list_tables().unwrap(), ["other"]);
        assert_filled(&db.open_table("other").unwrap().read().unwrap());
    }

    assert_eq!(contents(&path)["$index"].len(), 4);
}

/// A damaged file may lack the values of a table that has an index: the table then reads as an empty one,
/// as long as it has that index.
#[test]
fn a_table_that_the_file_lost_is_renamed_and_deleted_as_any_other() {
    let (_dir, path) = tmp_db();
    {
        let db = ArborDb::create(&path).unwrap();
        for name in ["other", "s", "t", "u"] {
            fill(&db, name);
        }
    }

    {
        let db = Database::open(&path).unwrap();
        let txn = db.begin_write().unwrap();
        for name in ["s", "t", "u"] {
            assert!(txn.delete_table(TableDefinition::<u128, &[u8]>::new(name)).unwrap());
        }
        txn.commit().unwrap();
    }

    {
        let db = ArborDb::open(&path).unwrap();
        let [s, t, u] = ["s", "t", "u"].map(|name| db.open_table(name).unwrap());
        for table in [&s, &t, &u] {
            assert!(table.read().unwrap().ls("").unwrap().is_empty());
            assert!(!table.check_index("by_age").unwrap().is_sound());
        }

        // The deletion takes the rows of its indexes, and a rename leaves them.
        assert!(db.delete_table("s").unwrap());
        assert!(is_not_found(s.read(), "s"));
        db.rename_table("t", "people").unwrap();
        assert!(t.has_index("by_age").unwrap());
        t.repair_index("by_age").unwrap();
        t.repair_index("by_age_again").unwrap();

        // Once its indexes are gone, nothing is left of the table: its name is free, and its handle leads nowhere.
        for index in ["by_age", "by_age_again"] {
            assert!(u.delete_index(index).unwrap());
        }
        db.rename_table("other", "u").unwrap();
        assert!(is_not_found(u.read(), "u"));
        assert_filled(&db.open_table("u").unwrap().read().unwrap());

        fill(&db, "people");
        assert_filled(&t.read().unwrap());
        assert_eq!(db.list_tables().unwrap(), ["people", "u"]);
    }

    // No row is left of the first and of the last ones.
    let raw = contents(&path);
    assert_eq!(raw["$index"].len(), 2 * 4);

    let db = ArborDb::open(&path).unwrap();
    for name in ["people", "u"] {
        let table = db.open_table(name).unwrap();
        assert_filled(&table.read().unwrap());
        assert!(table.check_indexes().unwrap().iter().all(|report| report.is_sound()));
    }
}

#[test]
fn the_room_of_a_deleted_table_goes_back_to_the_system_at_the_next_compaction() {
    let length = |path: &Path| fs::metadata(path).unwrap().len();

    let (_dir, path) = tmp_db();
    let db = ArborDb::create(&path).unwrap();
    fill(&db, "other");

    let w = db.open_table("drafts").unwrap().write().unwrap();
    for n in 0..40 {
        w.store(format!("drafts/{n}"), &format!("{n}").repeat(100_000)).unwrap();
    }
    w.commit().unwrap();
    assert!(length(&path) > 6_000_000, "{} bytes", length(&path));

    assert!(db.delete_table("drafts").unwrap());
    assert!(db.compact().unwrap());
    assert!(length(&path) < 1_000_000, "{} bytes", length(&path));
    assert_filled(&db.open_table("other").unwrap().read().unwrap());
}

/// A database buffers the times of its reads, and writes them at the next commit, which may come after the deletion.
#[cfg(feature = "entry-timestamps")]
#[test]
fn an_access_of_a_deleted_table_leaves_nothing_behind() {
    let (_dir, path) = tmp_db();

    {
        let db = ArborDb::create(&path).unwrap();
        let table = fill(&db, "users");
        let other = fill(&db, "other");

        assert_filled(&table.read().unwrap());
        assert!(db.delete_table("users").unwrap());
        db.flush_access_times().unwrap();

        // The snapshot reads the table before its deletion, and tells of it afterwards.
        let table = fill(&db, "users");
        let snapshot = table.read().unwrap();
        assert!(db.delete_table("users").unwrap());
        assert_filled(&snapshot);
        drop(snapshot);

        let w = other.write().unwrap();
        w.store("users/ann", &user(41)).unwrap();
        w.commit().unwrap();
    }

    let raw = contents(&path);
    assert_eq!(raw["$inodes"].len(), raw["other"].len());
}

/// Each table of the test below holds a number that no other one ever has, at this path.
const MARK: &str = "mark";

/// Threads create, rename and delete two tables over and over, while others read and write through the handles
/// that they opened on them. A handle leads to one table for as long as it lives, whatever the others do meanwhile:
/// none ever finds the number of another table, nor anything at all once its own is gone.
#[test]
fn a_handle_leads_to_one_table_whatever_other_threads_do_to_it() {
    const NAMES: [&str; 2] = ["a", "b"];
    const ROUNDS: usize = 400;

    /// The number that `read` finds at [`MARK`], in a transaction begun through `table`: `None` where it is empty,
    /// and an error once its table was deleted.
    fn mark(table: &Table) -> AdbResult<Option<i64>> {
        table.read()?.load(MARK)
    }

    /// Checks that what a handle finds follows what it `found` before: it may be empty until a table takes its name,
    /// then holds one number, until its table is deleted, for good.
    #[track_caller]
    fn check(found: &mut Option<AdbResult<i64>>, now: AdbResult<Option<i64>>) {
        match (&*found, now) {
            (None, Ok(None)) => {}
            (None, Ok(Some(mark))) => *found = Some(Ok(mark)),
            (Some(Ok(mark)), Ok(now)) => assert_eq!(now, Some(*mark)),
            (
                _,
                Err(
                    gone @ AdbError::TableNotFound {
                        ..
                    },
                ),
            ) => *found = Some(Err(gone)),
            (found, now) => panic!("{now:?} after {found:?}"),
        }
    }

    let db = ArborDb::create_in_memory().unwrap();
    let next = AtomicI64::new(0);
    let write = |table: &Table| -> AdbResult<i64> {
        let w = table.write()?.with_durability(Durability::None);

        // The table is there, or this transaction creates it.
        let mark = match w.load(MARK)? {
            Some(mark) => mark,
            None => {
                let mark = next.fetch_add(1, Ordering::Relaxed);
                w.store(MARK, &mark)?;

                mark
            }
        };
        w.commit()?;

        Ok(mark)
    };

    thread::scope(|scope| {
        // Two threads write through their handles, and two only read.
        for n in 0..4 {
            let (db, write) = (&db, &write);

            scope.spawn(move || {
                for round in 0..ROUNDS {
                    let table = db.open_table(NAMES[(n + round) % 2]).unwrap();
                    let mut found = None;

                    for step in 0..6 {
                        if n < 2 && step % 2 == 0 {
                            check(&mut found, write(&table).map(Some));
                        } else {
                            check(&mut found, mark(&table));
                        }
                    }
                }
            });
        }

        scope.spawn(|| {
            for round in 0..ROUNDS {
                let [name, new_name] = [round, round + 1].map(|n| NAMES[n % 2]);
                let renamed = db.rename_table(name, new_name);

                assert_matches!(
                    renamed,
                    Ok(()) | Err(AdbError::TableNotFound { .. } | AdbError::TableExists { .. })
                );
            }
        });

        scope.spawn(|| {
            for round in 0..ROUNDS {
                db.delete_table(NAMES[round / 2 % 2]).unwrap();
            }
        });
    });

    // Each table left has a number of its own, which its handles find by its name.
    let names = db.list_tables().unwrap();
    let marks: Vec<Option<i64>> = names
        .iter()
        .map(|name| mark(&db.open_table(name).unwrap()).unwrap())
        .collect();
    assert!(marks.iter().all(Option::is_some));
    assert_eq!(marks.iter().collect::<BTreeSet<_>>().len(), names.len());

    // Another round alone, now that the others ended.
    for name in NAMES {
        db.delete_table(name).unwrap();
    }
    assert!(db.list_tables().unwrap().is_empty());
}

/// The file of ArborDb 1.0 keeps its format, whatever happens to its tables.
#[test]
fn the_tables_of_a_database_of_1_0_0_are_renamed_and_deleted() {
    let (_dir, path) = tmp_db();
    let written = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/databases/1.0.0.arbordb");
    fs::copy(written, &path).unwrap();
    let before = contents(&path);

    {
        let db = ArborDb::open(&path).unwrap();
        assert_eq!(db.list_tables().unwrap(), ["other", "t"]);
        db.rename_table("t", "people").unwrap();
        assert!(db.delete_table("other").unwrap());

        let people = db.open_table("people").unwrap();
        let r = people.read().unwrap();
        assert_eq!(r.get_as::<i64>("users/ann", "age").unwrap(), Some(41));
        assert_eq!(r.query("by_age").reversed().count().unwrap(), 2);
        assert!(!db.open_table("t").unwrap().read().unwrap().exists("top").unwrap());
        fill(&db, "t");
    }

    let after = contents(&path);
    assert_eq!(after["$metadata"][&b"format_version"[..]], 1_u64.to_be_bytes());
    assert_eq!(after["t"], before["t"]);
    assert!(!after.contains_key("other"));

    let db = ArborDb::open(&path).unwrap();
    assert_eq!(db.list_tables().unwrap(), ["people", "t"]);
    assert_filled(&db.open_table("t").unwrap().read().unwrap());

    let r = db.open_table("people").unwrap().read().unwrap();
    let found = r.query("by_age").prefixed(&[Scalar::I64(30)]).run_paths().unwrap();
    assert_eq!(found.iter().map(ToString::to_string).collect::<Vec<_>>(), ["users/bob"]);
}
