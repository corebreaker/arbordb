//! [`ArborDb::rename_table`] changes the name of a table, and nothing else.
//!
//! In the file, a table keeps for life the name that it was created under: a rename writes one record of the metadata,
//! and no row of a table, however large. The values, their keys, their times and the indexes so stay as they are.
//! Every handle opened on the table follows it, and one opened on its new name, which no table had yet, leads to it.
//! The former name is free: another table may take it, and shares nothing with the one that left it.

mod raw_tables;

use std::{
    assert_matches,
    collections::BTreeMap,
    path::PathBuf,
    sync::mpsc::{self, RecvTimeoutError},
    thread,
    time::Duration,
};

use arbordb::{
    data::Scalar,
    entry::EntryKind,
    index::{AIndexed, IndexColumn, IndexDef},
    path::VPath,
    txn::ReadTxn,
    AdbError,
    AdbResult,
    ArborDb,
    Durability,
    Table,
};

use raw_tables::{contents, metadata, names_record, required_features, set_metadata, NAMES};

/// A user: an age, which the index `by_age` keys.
type User = BTreeMap<String, i64>;

/// A type that declares the index [`by_age`].
struct Users;

impl AIndexed for Users {
    fn index_defs(pattern: &str) -> Vec<IndexDef> {
        vec![by_age(pattern, false)]
    }
}

/// The index `by_age` of the users that `pattern` selects.
fn by_age(pattern: &str, unique: bool) -> IndexDef {
    let columns = vec![IndexColumn::asc(VPath::root().child_name("age"))];

    IndexDef::new(String::from("by_age"), String::from(pattern), columns, unique)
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

/// Stores in the table `name` of `db` the user `all/ann`, of the age `ann`, and `all/bob`, 30 years old,
/// which the index `by_age` keys, beside a directory with nothing in it.
fn fill(db: &ArborDb, name: &str, ann: i64) -> Table {
    let table = db.open_table(name).unwrap();
    table.create_index(&by_age("all/*", false)).unwrap();

    let w = table.write().unwrap();
    w.store("all/ann", &user(ann)).unwrap();
    w.store("all/bob", &user(30)).unwrap();
    w.mkdir("notes").unwrap();
    w.commit().unwrap();

    table
}

/// All that `r` tells of its table: each a-node, with its key, its value and its times, then what the index finds.
fn told(r: &ReadTxn) -> Vec<String> {
    let mut told = Vec::new();
    let mut left = vec![String::new()];

    while let Some(dir) = left.pop() {
        for entry in r.ls(dir.as_str()).unwrap() {
            let path = format!("{dir}/{}", entry.name());
            let value = match entry.kind() {
                EntryKind::Dir => None,
                EntryKind::File => r.load_value(path.as_str()).unwrap(),
            };

            told.push(format!("{path}, {:?}: {value:?}", entry.key()));
            #[cfg(feature = "entry-timestamps")]
            {
                let times = r.times(path.as_str()).unwrap().unwrap();
                told.push(format!("{path}: {}, {}", times.created(), times.modified()));
            }

            if entry.kind() == EntryKind::Dir {
                left.push(path);
            }
        }
    }

    for entry in r.query("by_age").run_entries().unwrap() {
        told.push(format!("{}, {:?}: {:?}", entry.path(), entry.key(), entry.columns()));
    }

    told
}

/// The age of the user `all/ann` in `table`, as a snapshot reads it.
#[track_caller]
fn ann(table: &Table) -> Option<i64> {
    table.read().unwrap().get_as("all/ann", "age").unwrap()
}

#[test]
fn a_rename_writes_one_record_and_no_row_of_a_table() {
    let (_dir, path) = tmp_db();
    {
        let db = ArborDb::create(&path).unwrap();
        fill(&db, "users", 41);
        fill(&db, "orders", 50);
    }
    let before = contents(&path);
    assert!(!before["$metadata"].contains_key(NAMES.as_bytes()));

    let required = required_features(&path);
    ArborDb::open(&path).unwrap().rename_table("users", "people").unwrap();

    // The table keeps its name in the file, and ArborDb 1.0, which would look for it there, opens the file no more.
    let mut after = contents(&path);
    assert_eq!(
        required_features(&path),
        [required.as_slice(), &[String::from("table-names")]].concat()
    );

    let metadata = after.get_mut("$metadata").unwrap();
    let record = metadata.remove(NAMES.as_bytes()).unwrap();
    assert_eq!(record, names_record(0, &[("users", "people")]));

    let requirements = b"requirements".to_vec();
    metadata.insert(requirements.clone(), before["$metadata"][&requirements].clone());
    assert_eq!(after, before);
}

#[test]
fn a_renamed_table_holds_what_it_held_and_each_handle_follows_it() {
    let (_dir, path) = tmp_db();
    let held;

    {
        let db = ArborDb::create(&path).unwrap();
        let table = fill(&db, "users", 41);
        let clone = table.clone();
        held = told(&table.read().unwrap());

        // No table has the new name yet: the handle reads an empty table, and waits for one to take the name.
        let waiting = db.open_table("people").unwrap();
        {
            let r = waiting.read().unwrap();
            assert!(r.ls("").unwrap().is_empty());
            assert!(!r.exists("all/ann").unwrap());
            assert_matches!(r.query("by_age").count(), Err(AdbError::IndexNotFound { .. }));
        }

        // A name that a handle lent stays as it was.
        let name = table.name();
        db.rename_table(name, "people").unwrap();
        assert_eq!(name, "users");
        assert_eq!(db.list_tables().unwrap(), ["people"]);

        for handle in [&table, &clone, &waiting, &db.open_table("people").unwrap()] {
            assert_eq!(handle.name(), "people");
            assert!(handle.has_index("by_age").unwrap());
            assert_eq!(told(&handle.read().unwrap()), held);
        }

        // Each of them writes the table that the others read.
        for (age, writer) in [&table, &clone, &waiting].into_iter().enumerate() {
            let w = writer.write().unwrap();
            w.store("all/ann", &user(age as i64)).unwrap();
            w.commit().unwrap();

            for reader in [&table, &clone, &waiting] {
                assert_eq!(ann(reader), Some(age as i64));
            }
        }

        // It follows a second rename as it did the first, and so does the handle that waited.
        db.rename_table("people", "staff").unwrap();
        for handle in [&table, &clone, &waiting] {
            assert_eq!((handle.name(), ann(handle)), ("staff", Some(2)));
        }

        let w = table.write().unwrap();
        w.store("all/ann", &user(41)).unwrap();
        w.commit().unwrap();
    }

    // Reopened, the table has its last name, and holds as much: no key changed, nor any time but that of the value
    // written since.
    let db = ArborDb::open(&path).unwrap();
    assert_eq!(db.list_tables().unwrap(), ["staff"]);

    let table = db.open_table("staff").unwrap();
    assert!(table.check_index("by_age").unwrap().is_sound());

    let is_of_ann = |line: &&String| cfg!(feature = "entry-timestamps") && line.starts_with("/all/ann: ");
    let now = told(&table.read().unwrap());
    assert_eq!(now.len(), held.len());
    for (now, before) in now.iter().zip(&held) {
        assert!(now == before || is_of_ann(&before), "{now}, {before}");
    }
}

#[test]
fn a_new_table_takes_the_name_that_a_rename_left_and_shares_nothing() {
    let (_dir, path) = tmp_db();

    {
        let db = ArborDb::create(&path).unwrap();
        let people = fill(&db, "users", 41);
        let held = told(&people.read().unwrap());
        db.rename_table("users", "people").unwrap();

        // The name is free: a handle opened there finds nothing of the table that left it.
        let users = db.open_table("users").unwrap();
        assert!(users.read().unwrap().ls("").unwrap().is_empty());
        assert!(!users.has_index("by_age").unwrap());
        assert_eq!(users.index_def("by_age").unwrap(), None);
        assert!(users.check_indexes().unwrap().is_empty());
        assert_eq!(db.list_tables().unwrap(), ["people"]);

        // Its index has the name of the one that the other table keeps, and another definition.
        users.create_index(&by_age("*", true)).unwrap();
        let w = users.write().unwrap();
        w.store("cid", &user(35)).unwrap();
        w.store("all/ann", &user(20)).unwrap();
        w.commit().unwrap();

        assert_eq!(db.list_tables().unwrap(), ["people", "users"]);
        assert_eq!(told(&people.read().unwrap()), held);
        assert_eq!(people.index_def("by_age").unwrap(), Some(by_age("all/*", false)));
        assert_eq!((people.name(), users.name()), ("people", "users"));
    }

    // In the file, the first one is still the table `users`, and the second one has a number.
    let raw = contents(&path);
    let tables: Vec<&str> = raw
        .keys()
        .map(String::as_str)
        .filter(|name| !["$metadata", "$index", "$inodes"].contains(name))
        .collect();
    assert_eq!(tables, ["$table-0", "users"]);
    assert_eq!(
        raw["$metadata"][NAMES.as_bytes()],
        names_record(1, &[("$table-0", "users"), ("users", "people")])
    );

    let db = ArborDb::open(&path).unwrap();
    assert_eq!(db.list_tables().unwrap(), ["people", "users"]);

    let [people, users] = ["people", "users"].map(|name| db.open_table(name).unwrap());
    assert_eq!((ann(&people), ann(&users)), (Some(41), Some(20)));
    assert_eq!(people.read().unwrap().query("by_age").count().unwrap(), 2);
    assert_eq!(users.read().unwrap().query("by_age").count().unwrap(), 1);
    assert_eq!(people.index_def("by_age").unwrap(), Some(by_age("all/*", false)));
    assert_eq!(users.index_def("by_age").unwrap(), Some(by_age("*", true)));

    for table in [&people, &users] {
        assert!(table.check_index("by_age").unwrap().is_sound());
    }
}

#[test]
fn two_tables_exchange_their_names() {
    let (_dir, path) = tmp_db();

    {
        let db = ArborDb::create(&path).unwrap();
        let first = fill(&db, "a", 1);
        let second = fill(&db, "b", 2);

        for (name, new_name) in [("a", "c"), ("b", "a"), ("c", "b")] {
            db.rename_table(name, new_name).unwrap();
        }

        assert_eq!((first.name(), ann(&first)), ("b", Some(1)));
        assert_eq!((second.name(), ann(&second)), ("a", Some(2)));
        assert_eq!(ann(&db.open_table("a").unwrap()), Some(2));
        assert_eq!(ann(&db.open_table("b").unwrap()), Some(1));
    }

    {
        let db = ArborDb::open(&path).unwrap();
        assert_eq!(db.list_tables().unwrap(), ["a", "b"]);
        assert_eq!(ann(&db.open_table("a").unwrap()), Some(2));
        assert_eq!(ann(&db.open_table("b").unwrap()), Some(1));

        // Each takes its first name back, and the record names no table any more.
        for (name, new_name) in [("a", "c"), ("b", "a"), ("c", "b")] {
            db.rename_table(name, new_name).unwrap();
        }
        assert_eq!(ann(&db.open_table("a").unwrap()), Some(1));
    }

    assert_eq!(metadata(&path, NAMES).unwrap(), names_record(0, &[]));

    let db = ArborDb::open(&path).unwrap();
    assert_eq!(db.list_tables().unwrap(), ["a", "b"]);
    assert_eq!(ann(&db.open_table("a").unwrap()), Some(1));
    assert_eq!(ann(&db.open_table("b").unwrap()), Some(2));
}

#[test]
fn a_refused_rename_changes_nothing() {
    let (_dir, path) = tmp_db();
    {
        let db = ArborDb::create(&path).unwrap();
        fill(&db, "users", 41);
        fill(&db, "orders", 50);
    }
    let before = contents(&path);

    {
        let db = ArborDb::open(&path).unwrap();
        let [users, orders, nobody] = ["users", "orders", "nobody"].map(|name| db.open_table(name).unwrap());

        // A table that was opened, and never written to, is none yet.
        for (name, new_name, missing) in [("nobody", "people", "nobody"), ("nobody", "users", "nobody")] {
            assert_matches!(
                db.rename_table(name, new_name),
                Err(AdbError::TableNotFound { table }) if table == missing
            );
        }

        for (name, new_name) in [("users", "orders"), ("orders", "users"), ("users", "users")] {
            assert_matches!(
                db.rename_table(name, new_name),
                Err(AdbError::TableExists { table }) if table == new_name
            );
        }

        for (name, new_name) in [
            ("users", ""),
            ("", "people"),
            ("users", "$people"),
            ("$metadata", "people"),
            ("nobody", "$index"),
        ] {
            assert_matches!(
                db.rename_table(name, new_name),
                Err(AdbError::InvalidTableName(_)),
                "{name}, {new_name}"
            );
        }

        assert_eq!(
            (users.name(), orders.name(), nobody.name()),
            ("users", "orders", "nobody")
        );
        assert_eq!((ann(&users), ann(&orders), ann(&nobody)), (Some(41), Some(50), None));
    }

    assert_eq!(contents(&path), before);
}

#[test]
fn a_rename_waits_for_the_writer_that_lives_and_leaves_the_snapshots_alone() {
    let db = ArborDb::create_in_memory().unwrap();
    let table = fill(&db, "users", 41);

    let snapshot = table.read().unwrap();
    let w = table.write().unwrap();
    w.store("all/ann", &user(42)).unwrap();

    thread::scope(|scope| {
        let (done, renamed) = mpsc::channel();
        let db = &db;
        scope.spawn(move || done.send(db.rename_table("users", "people")).unwrap());

        // The writer goes on under the name that the table has as long as it lives.
        assert_eq!(
            renamed.recv_timeout(Duration::from_millis(100)).map(drop),
            Err(RecvTimeoutError::Timeout)
        );
        assert_eq!(table.name(), "users");
        w.store("all/cid", &user(35)).unwrap();
        w.commit().unwrap();

        renamed.recv().unwrap().unwrap();
    });

    // The snapshot had read nothing yet: it finds the table as it was, by the name that it has in the file.
    assert_eq!(snapshot.get_as::<i64>("all/ann", "age").unwrap(), Some(41));
    assert_eq!(snapshot.query("by_age").count().unwrap(), 2);

    assert_eq!(table.name(), "people");
    assert_eq!(ann(&table), Some(42));
    assert_eq!(table.read().unwrap().query("by_age").count().unwrap(), 3);
}

/// A call that creates the table that it is given, where the database holds none of its name.
type Creation = fn(&Table) -> AdbResult<()>;

#[test]
fn each_call_that_creates_a_table_records_its_name() {
    let written = |table: &Table, write: fn(&arbordb::txn::WriteTxn) -> AdbResult<()>| {
        let w = table.write()?.with_durability(Durability::None);
        write(&w)?;
        w.commit()
    };

    let creations: [(&str, Creation); 7] = [
        ("store", |table| {
            let w = table.write()?;
            w.store("all/ann", &user(41))?;
            w.commit()
        }),
        ("mkdir", |table| {
            let w = table.write()?;
            w.mkdir("all")?;
            w.commit()
        }),
        // A writer opens the table for a read too, and so creates it, as it always did.
        ("a read of a writer", |table| {
            let w = table.write()?;
            assert_eq!(w.load::<User>("all/ann")?, None);
            w.commit()
        }),
        ("create_index", |table| table.create_index(&by_age("all/*", true))),
        ("ensure_index", |table| table.ensure_index(&by_age("all/*", true))),
        ("create_indexes", |table| table.create_indexes::<Users>("all/*")),
        ("ensure_indexes", |table| table.ensure_indexes::<Users>("all/*")),
    ];

    let (_dir, path) = tmp_db();
    fill(&ArborDb::create(&path).unwrap(), "users", 41);

    for renamed in [false, true] {
        if renamed {
            ArborDb::open(&path).unwrap().rename_table("users", "people").unwrap();
        }

        for (n, (call, create)) in creations.into_iter().enumerate() {
            let name = format!("{call}, {renamed}");

            {
                let db = ArborDb::open(&path).unwrap();
                let [table, other] = [(); 2].map(|()| db.open_table(&name).unwrap());

                // What a transaction that is dropped, or that writes nothing, would create is never there.
                {
                    let w = table.write().unwrap();
                    w.store("lost", &1_i64).unwrap();
                }
                written(&table, |_| Ok(())).unwrap();
                assert!(!db.list_tables().unwrap().contains(&name), "{name}");

                create(&table).unwrap();
                assert!(db.list_tables().unwrap().contains(&name), "{name}");

                // Another handle, opened while no table had the name, leads to the same table.
                assert!(!other.read().unwrap().exists("lost").unwrap());
                assert_eq!(
                    other.has_index("by_age").unwrap(),
                    call.ends_with("index") || call.ends_with("indexes")
                );
                written(&other, |w| w.store("all/bob", &user(30))).unwrap();
                assert!(table.read().unwrap().exists("all/bob").unwrap(), "{name}");
                assert_eq!((table.name(), other.name()), (name.as_str(), name.as_str()));
            }

            // Once a table was renamed, each new one has a number in the file, and none before.
            let raw = contents(&path);
            let id = if renamed { format!("$table-{n}") } else { name.clone() };
            assert!(raw.contains_key(&id), "{name}: {:?}", raw.keys());

            let db = ArborDb::open(&path).unwrap();
            let table = db.open_table(&name).unwrap();
            assert!(table.read().unwrap().exists("all/bob").unwrap(), "{name}");
            for report in table.check_indexes().unwrap() {
                assert!(report.is_sound(), "{name}: {report:?}");
            }
        }
    }

    // Each kept the name that it was created under, before the rename and after it.
    let mut names: Vec<String> = [false, true]
        .into_iter()
        .flat_map(|renamed| creations.map(|(call, _)| format!("{call}, {renamed}")))
        .chain([String::from("people")])
        .collect();
    names.sort();

    assert_eq!(ArborDb::open(&path).unwrap().list_tables().unwrap(), names);
}

#[test]
fn names_that_cannot_be_read_fail_the_calls_that_need_them() {
    let (_dir, path) = tmp_db();
    {
        let db = ArborDb::create(&path).unwrap();
        fill(&db, "users", 41);
        db.rename_table("users", "people").unwrap();
        fill(&db, "users", 20);
    }

    let names = metadata(&path, NAMES).unwrap();
    set_metadata(&path, NAMES, Some(&[]));
    {
        let db = ArborDb::open(&path).unwrap();
        for (call, result) in [
            ("open_table", db.open_table("people").map(drop)),
            ("list_tables", db.list_tables().map(drop)),
            ("rename_table", db.rename_table("people", "staff")),
            ("delete_table", db.delete_table("people").map(drop)),
        ] {
            assert_matches!(result, Err(AdbError::Corrupt(_)), "{call}");
        }
    }

    // With no record of its name, a table that only a number identifies is one of no name.
    set_metadata(&path, NAMES, None);
    {
        let db = ArborDb::open(&path).unwrap();
        assert_matches!(
            db.list_tables(),
            Err(AdbError::Corrupt(message)) if message == "the table '$table-0' has no name"
        );
    }

    set_metadata(&path, NAMES, Some(&names));
    let db = ArborDb::open(&path).unwrap();
    assert_eq!(ann(&db.open_table("people").unwrap()), Some(41));
    assert_eq!(ann(&db.open_table("users").unwrap()), Some(20));
}

#[test]
fn an_index_of_a_renamed_table_is_told_by_the_name_of_the_table() {
    let db = ArborDb::create_in_memory().unwrap();
    let table = fill(&db, "users", 41);
    db.rename_table("users", "people").unwrap();

    // Another index of that name: its refusal names the table as the application does.
    assert_matches!(
        table.create_index(&by_age("all/*", true)),
        Err(AdbError::SchemaMismatch(message)) if message.contains("on table 'people'")
    );

    // It is registered, found, repaired and dropped as before.
    table.create_index(&by_age("all/*", false)).unwrap();
    assert!(table.repair_index("by_age").unwrap().is_sound());
    let found = table
        .read()
        .unwrap()
        .find::<User>("by_age", &[Scalar::I64(30)])
        .unwrap();
    assert_eq!(found, [user(30)]);
    assert!(table.delete_index("by_age").unwrap());
    assert!(!table.has_index("by_age").unwrap());

    db.rename_table("people", "users").unwrap();
    assert!(!table.has_index("by_age").unwrap());
    table.create_index(&by_age("all/*", true)).unwrap();
    assert_eq!(table.read().unwrap().query("by_age").count().unwrap(), 2);
}
