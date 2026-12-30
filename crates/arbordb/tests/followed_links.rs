//! A link ([`FKey`]) leads to one value for as long as that one is stored: [`ReadTxn::link`] makes it,
//! and [`ReadTxn::follow`] loads the value, as the calls of a [`WriteTxn`] do.
//!
//! - Nothing that becomes of the value, of the directories that hold it or of the name of its table breaks the link.
//! - Once the value is removed, or its table deleted, the link is dead for good, whatever takes the place of either.
//! - Each transaction follows a link in the version of the database that it reads, whichever table it leads to.
//! - To follow a link is to load its value: it asks for the same rights, and makes the same access.
//! - Any other read by the link finds that value where `follow` does. By a dead link, it finds nothing.
//!
//! `foreign_keys.rs` tells how a value holds a link, and `keys.rs` what each read answers by one.

mod raw_tables;

use std::{
    assert_matches,
    collections::BTreeMap,
    fmt::Debug,
    path::PathBuf,
    sync::atomic::{AtomicBool, Ordering},
    thread,
    time::Duration,
};

use uuid::Uuid;

use arbordb::{
    data::{MapMut, Scalar},
    entry::EntryKind,
    export::JsonExporter,
    index::{IndexColumn, IndexDef},
    path::{APath, Location, VPath},
    txn::{ReadTxn, WriteTxn},
    AData,
    AKey,
    AdbError,
    AdbResult,
    ArborDb,
    Durability,
    FKey,
    Value,
};

use raw_tables::{names_record, set_metadata, NAMES};

/// A user: an age.
type User = BTreeMap<String, i64>;

/// A pet: the link to its owner.
type Pet = BTreeMap<String, FKey<User>>;

fn user(age: i64) -> User {
    BTreeMap::from([(String::from("age"), age)])
}

fn pet(owner: &FKey<User>) -> Pet {
    BTreeMap::from([(String::from("owner"), owner.clone())])
}

/// A throwaway path for a database file.
fn tmp_db() -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("db.redb");

    (dir, path)
}

/// Commits what `write` does in the table `name` of `db`, and hands back what it returns.
#[track_caller]
fn within<T>(db: &ArborDb, name: &str, write: impl FnOnce(&WriteTxn) -> T) -> T {
    let w = db.open_table(name).unwrap().write().unwrap();
    let written = write(&w);
    w.commit().unwrap();

    written
}

/// Stores in the table `users` of `db` the user `team/ann`, 41 years old, and in its table `pets` the pet `rex`,
/// which holds the link to her that is returned.
fn fill(db: &ArborDb) -> FKey<User> {
    let ann = within(db, "users", |w| {
        w.store("team/ann", &user(41)).unwrap();

        w.link("team/ann").unwrap().unwrap()
    });
    within(db, "pets", |w| w.store("rex", &pet(&ann)).unwrap());

    ann
}

/// A database in memory that holds what [`fill`] stores, and the link that it returns.
fn linked() -> (ArborDb, FKey<User>) {
    let db = ArborDb::create_in_memory().unwrap();
    let ann = fill(&db);

    (db, ann)
}

/// What `$txn` finds as it follows `$link`, once its other reads by that link are seen to agree with it.
macro_rules! followed {
    ($txn:expr, $link:expr, $case:expr) => {{
        let (txn, link, case) = (&$txn, $link, &$case);
        let found = txn.follow(link);

        let needing = [
            txn.ls(link).map(drop),
            txn.export_to_json(link, None).map(drop),
            txn.link::<Value>(link).map(drop),
        ];
        assert_agree(&found, txn.load(link), txn.kind(link), needing, case);

        found
    }};
}

/// Asserts that the reads of a transaction by a link agree with `followed`, what it finds as it follows the link:
/// what it loads, the kind of what is there, and what becomes of the reads that need a directory, a file,
/// then a file or nothing.
#[track_caller]
fn assert_agree<T>(
    followed: &AdbResult<T>,
    loaded: AdbResult<Option<T>>,
    kind: AdbResult<Option<EntryKind>>,
    [listed, exported, linked]: [AdbResult<()>; 3],
    case: &str,
) {
    match followed {
        Ok(_) => {
            assert!(loaded.unwrap().is_some(), "{case}");
            assert_eq!(kind.unwrap(), Some(EntryKind::File), "{case}");
            assert_matches!(listed, Err(AdbError::CannotAccess(_)), "{case}");
            assert_matches!([exported, linked], [Ok(()), Ok(())], "{case}");
        }
        Err(
            dead @ AdbError::LinkedValueNotFound {
                ..
            },
        ) => {
            assert!(loaded.unwrap().is_none(), "{case}");
            assert_eq!(kind.unwrap(), None, "{case}");
            assert_matches!(linked, Ok(()), "{case}");

            for failed in [listed, exported] {
                assert_eq!(failed.unwrap_err().to_string(), dead.to_string(), "{case}");
            }
        }
        // It leads to a value of another type, to a directory, or to what its user may not read.
        Err(error) => {
            assert_eq!(loaded.map(drop).unwrap_err().to_string(), error.to_string(), "{case}");
        }
    }
}

/// What each kind of transaction finds as it follows `link` in `db`, beside what it is:
/// a snapshot and a writer of each table, that of the linked value or another one, then of one that nothing wrote yet.
/// Its other reads by the link agree.
fn each_follow<T: AData>(db: &ArborDb, link: &FKey<T>) -> Vec<(String, AdbResult<T>)> {
    let mut tables = db.list_tables().unwrap();
    tables.push(String::from("never written"));

    let mut found = Vec::new();
    for name in tables {
        let table = db.open_table(&name).unwrap();
        let r = table.read().unwrap();

        // Twice, since a transaction answers from what it keeps the second time.
        let case = format!("a snapshot of '{name}'");
        found.extend([(); 2].map(|()| (case.clone(), followed!(r, link, case))));

        if !db.is_readonly() {
            let w = table.write().unwrap();
            let case = format!("a writer of '{name}'");
            found.extend([(); 2].map(|()| (case.clone(), followed!(w, link, case))));
        }
    }

    found
}

/// Asserts that `link` leads to `value` in `db`, whatever transaction follows it.
#[track_caller]
fn assert_leads<T: AData + Debug + PartialEq>(db: &ArborDb, link: &FKey<T>, value: &T, case: &str) {
    for (txn, found) in each_follow(db, link) {
        match found {
            Ok(found) => assert_eq!(found, *value, "{txn}, {case}"),
            Err(error) => panic!("{txn}, {case}: {error}"),
        }
    }
}

/// Asserts that `found` is the failure of a transaction that followed `link` to nothing in the table named `table`,
/// or to no table at all where that is `None`.
#[track_caller]
fn assert_not_found<T: Debug>(found: AdbResult<T>, link: &FKey<impl Sized>, table: Option<&str>, case: &str) {
    assert_matches!(
        found,
        Err(AdbError::LinkedValueNotFound { table: told, key }) if told.as_deref() == table && key == link.key(),
        "{case}, expected in {table:?}"
    );
}

/// Asserts that `link` leads to nothing in `db`, whatever transaction follows it, as [`assert_not_found`] does.
#[track_caller]
fn assert_dead<T: AData + Debug>(db: &ArborDb, link: &FKey<T>, table: Option<&str>, case: &str) {
    for (txn, found) in each_follow(db, link) {
        assert_not_found(found, link, table, &format!("{txn}, {case}"));
    }
}

/// A change of a database.
type Change = fn(&ArborDb);

/// What a version of a database holds of the user that a link leads to: an age,
/// or nothing, with the name that the table of the link has there, if there is one.
type Found = Result<i64, Option<&'static str>>;

#[test]
fn a_link_leads_to_its_value_whatever_becomes_of_it() {
    // Each comes after the one before it, beside the age that the link leads to from then on.
    let changes: [(&str, i64, Change); 11] = [
        ("stored", 41, |_| {}),
        ("moved", 41, |db| {
            within(db, "users", |w| w.mv("team/ann", "staff/ann").unwrap());
        }),
        ("another one where it was", 41, |db| {
            within(db, "users", |w| w.store("team/ann", &user(1)).unwrap());
        }),
        ("stored over", 42, |db| {
            within(db, "users", |w| w.store("staff/ann", &user(42)).unwrap());
        }),
        ("edited in place", 43, |db| {
            within(db, "users", |w| {
                let ann: MapMut<'_, i64> = w.fetch_mut("staff/ann").unwrap().unwrap();
                ann.insert("age", &43).unwrap();
            });
        }),
        ("moved with its directory", 43, |db| {
            within(db, "users", |w| w.mv("staff", "all/staff").unwrap());
        }),
        ("copied", 43, |db| {
            within(db, "users", |w| {
                w.cp("all", "copy").unwrap();
                w.store("copy/staff/ann", &user(2)).unwrap();
            });
        }),
        ("in a renamed table", 43, |db| {
            db.rename_table("users", "people").unwrap()
        }),
        ("beside a table of the former name", 43, |db| {
            within(db, "users", |w| w.store("all/staff/ann", &user(3)).unwrap());
        }),
        ("stored over in the renamed table", 44, |db| {
            within(db, "people", |w| w.store("all/staff/ann", &user(44)).unwrap());
        }),
        ("held by a pet of a renamed table", 44, |db| {
            db.rename_table("pets", "animals").unwrap();
            db.rename_table("animals", "pets").unwrap();
        }),
    ];

    // What a database remembers of the tables that links led to is gone once it is opened again.
    for reopens in [false, true] {
        let (_dir, path) = tmp_db();
        let mut db = ArborDb::create(&path).unwrap();
        let ann = fill(&db);

        for (change, age, make) in changes {
            make(&db);
            if reopens {
                drop(db);
                db = ArborDb::open(&path).unwrap();
            }

            let r = db.open_table("pets").unwrap().read().unwrap();
            let rex: Pet = r.load("rex").unwrap().unwrap();
            drop(r);

            assert_eq!(rex["owner"], ann, "{change}");
            assert_leads(
                &db,
                &rex["owner"],
                &user(age),
                &format!("{change}, reopened: {reopens}"),
            );
        }
    }
}

#[test]
fn a_link_is_dead_once_its_value_is_removed_whatever_takes_its_place() {
    type Removal = fn(&WriteTxn);

    // Beside the user `bob`, who takes her place in some of them.
    let removals: [(&str, Removal); 7] = [
        ("removed", |w| assert!(w.rm("team/ann").unwrap())),
        ("removed with its directory", |w| assert!(w.rm("team").unwrap())),
        ("removed, then stored again", |w| {
            assert!(w.rm("team/ann").unwrap());
            w.store("team/ann", &user(41)).unwrap();
        }),
        ("another one moved over it", |w| w.mv("bob", "team/ann").unwrap()),
        ("another one copied over it", |w| w.cp("bob", "team/ann").unwrap()),
        ("another one stored over its directory", |w| {
            w.store("team", &user(1)).unwrap()
        }),
        ("a directory moved over its own", |w| {
            w.cp("team", "copy").unwrap();
            w.mv("copy", "team").unwrap();
        }),
    ];

    for (removal, remove) in removals {
        let (db, ann) = linked();
        within(&db, "users", |w| w.store("bob", &user(30)).unwrap());
        assert_leads(&db, &ann, &user(41), removal);

        within(&db, "users", remove);
        assert_dead(&db, &ann, Some("users"), removal);

        // The failure tells the name that the table has by then.
        db.rename_table("users", "people").unwrap();
        assert_dead(&db, &ann, Some("people"), removal);
    }
}

#[test]
fn a_link_is_dead_once_its_table_is_deleted_whatever_takes_its_name() {
    let (_dir, path) = tmp_db();
    let ann = fill(&ArborDb::create(&path).unwrap());

    // The table is deleted once it was followed to, or before any handle leads to it.
    for followed in [true, false] {
        let db = ArborDb::open(&path).unwrap();
        let link = if followed {
            assert_leads(&db, &ann, &user(41), "stored");

            ann.clone()
        } else {
            let users = db.open_table("users").unwrap().read().unwrap();
            let link = users.link("team/ann").unwrap().unwrap();
            assert_ne!(link, ann);

            link
        };

        let db = if followed {
            db
        } else {
            drop(db);

            ArborDb::open(&path).unwrap()
        };

        assert!(db.delete_table("users").unwrap());
        assert_dead(&db, &link, None, "deleted");

        // Nor does it lead to the same path in the table that takes the name.
        within(&db, "users", |w| w.store("team/ann", &user(41)).unwrap());
        assert_dead(&db, &link, None, "its name is taken");
    }
}

#[test]
fn a_dead_link_is_held_moved_and_copied_as_any_other() {
    let (db, ann) = linked();
    within(&db, "users", |w| assert!(w.rm("team").unwrap()));

    within(&db, "pets", |w| {
        w.store("kim", &pet(&ann)).unwrap();
        w.mv("rex", "old/rex").unwrap();
        w.cp("old", "copy").unwrap();
    });
    assert!(db.delete_table("users").unwrap());

    let r = db.open_table("pets").unwrap().read().unwrap();
    for name in ["kim", "old/rex", "copy/rex"] {
        assert_eq!(r.load::<Pet>(name).unwrap(), Some(pet(&ann)), "{name}");
    }

    within(&db, "pets", |w| assert!(w.rm("kim").unwrap()));
}

#[test]
fn a_copy_holds_the_links_of_what_it_was_made_of() {
    let (db, ann) = linked();

    // The copy of the directory holds one of the value that the link leads to, beside the link.
    within(&db, "users", |w| {
        w.store("team/rex", &pet(&ann)).unwrap();
        w.cp("team", "copy").unwrap();
        w.store("copy/ann", &user(1)).unwrap();
    });

    let r = db.open_table("users").unwrap().read().unwrap();
    let rex: Pet = r.load("copy/rex").unwrap().unwrap();
    assert_eq!(rex["owner"], ann);
    assert_eq!(r.follow(&rex["owner"]).unwrap(), user(41));

    let copy: FKey<User> = r.link("copy/ann").unwrap().unwrap();
    assert_ne!(copy, ann);
    assert_eq!(r.follow(&copy).unwrap(), user(1));
}

/// Asserts that `found`, what a transaction finds as it follows `link`, is what its version holds: `expected`.
#[track_caller]
fn assert_finds(found: AdbResult<User>, link: &FKey<User>, expected: Found, case: &str) {
    match expected {
        Ok(age) => assert_eq!(found.unwrap(), user(age), "{case}"),
        Err(table) => assert_not_found(found, link, table, case),
    }
}

#[test]
fn each_snapshot_follows_a_link_in_the_version_that_it_reads() {
    // What makes each version out of the one before it, and what a link to the user finds there.
    let versions: [(&str, Change, Found); 9] = [
        ("stored", |_| {}, Ok(41)),
        (
            "stored over",
            |db| within(db, "users", |w| w.store("team/ann", &user(42)).unwrap()),
            Ok(42),
        ),
        ("renamed", |db| db.rename_table("users", "people").unwrap(), Ok(42)),
        (
            "its former name taken",
            |db| within(db, "users", |w| w.store("team/ann", &user(1)).unwrap()),
            Ok(42),
        ),
        (
            "moved",
            |db| within(db, "people", |w| w.mv("team/ann", "ann").unwrap()),
            Ok(42),
        ),
        (
            "removed",
            |db| within(db, "people", |w| assert!(w.rm("ann").unwrap())),
            Err(Some("people")),
        ),
        (
            "renamed again",
            |db| db.rename_table("people", "staff").unwrap(),
            Err(Some("staff")),
        ),
        ("deleted", |db| assert!(db.delete_table("staff").unwrap()), Err(None)),
        (
            "its last name taken",
            |db| within(db, "staff", |w| w.store("ann", &user(2)).unwrap()),
            Err(None),
        ),
    ];

    // Each snapshot follows the link after each change, or once every version is made alone:
    // it then finds nothing of its table among those that the handles of the database lead to.
    for after_each in [true, false] {
        let db = ArborDb::create_in_memory().unwrap();
        let [users, pets] = ["users", "pets"].map(|name| db.open_table(name).unwrap());

        let before = [&users, &pets].map(|table| table.read().unwrap());
        let ann = fill(&db);
        let mut snapshots: Vec<(ReadTxn, &str, Found)> = before.map(|r| (r, "not stored yet", Err(None))).into();

        // Links lead to the table from the first change on, even from a version that holds none yet.
        let assert_each = |snapshots: &[(ReadTxn, &str, Found)], last: &str| {
            for (r, version, expected) in snapshots {
                let case = format!("{version}, once {last}, after each: {after_each}");
                assert_finds(followed!(r, &ann, case), &ann, *expected, &case);
            }
        };

        for (version, make, expected) in versions {
            make(&db);

            // The handle on the table of the user leads to it for as long as there is one.
            let begun = [&users, &pets].into_iter().filter_map(|table| table.read().ok());
            snapshots.extend(begun.map(|r| (r, version, expected)));

            if after_each {
                assert_each(&snapshots, version);
            }
        }

        assert_eq!(snapshots.len(), 2 + 7 * 2 + 2);
        assert_each(&snapshots, "every version is made");
    }
}

#[test]
fn a_writer_follows_the_links_to_its_own_table_in_what_it_has_written() {
    let columns = vec![IndexColumn::asc(VPath::root().child_name("age"))];
    let by_age = IndexDef::new(String::from("by_age"), String::from("**"), columns, false);

    // Without an index, the transaction holds the directories that it changes, and the files that it edits.
    for is_indexed in [false, true] {
        let (db, ann) = linked();
        let users = db.open_table("users").unwrap();
        if is_indexed {
            users.create_index(&by_age).unwrap();
        }

        for commits in [false, true] {
            let case = format!("indexed: {is_indexed}, commits: {commits}");
            let before = users.read().unwrap();
            let w = users.write().unwrap();

            // A value that it has just stored, then moved, then edited.
            w.store("bob", &user(30)).unwrap();
            let bob: FKey<User> = w.link("bob").unwrap().unwrap();
            assert_eq!(followed!(w, &bob, case).unwrap(), user(30), "{case}");

            w.mv("bob", "team/bob").unwrap();
            {
                let bob: MapMut<'_, i64> = w.fetch_mut("team/bob").unwrap().unwrap();
                bob.insert("age", &31).unwrap();
            }
            assert_eq!(followed!(w, &bob, case).unwrap(), user(31), "{case}");

            // One that was there before, which it stores over, then removes.
            w.store("team/ann", &user(42)).unwrap();
            assert_eq!(followed!(w, &ann, case).unwrap(), user(42), "{case}");
            assert!(w.rm("team/ann").unwrap());
            assert_not_found(followed!(w, &ann, case), &ann, Some("users"), &case);

            // No other transaction finds any of it before the commit, nor after it where it began before.
            let meanwhile = users.read().unwrap();
            if commits {
                w.commit().unwrap();
            } else {
                drop(w);
            }

            for r in [before, meanwhile] {
                assert_eq!(followed!(r, &ann, case).unwrap(), user(41), "{case}");
                assert_not_found(followed!(r, &bob, case), &bob, Some("users"), &case);
            }

            if commits {
                assert_dead(&db, &ann, Some("users"), &case);
                assert_leads(&db, &bob, &user(31), &case);
            } else {
                assert_leads(&db, &ann, &user(41), &case);
                assert_dead(&db, &bob, Some("users"), &case);
            }
        }
    }
}

#[test]
fn a_writer_follows_the_links_to_another_table_in_the_latest_version() {
    let (db, ann) = linked();
    let pets = db.open_table("pets").unwrap();
    let older = pets.read().unwrap();

    within(&db, "users", |w| w.store("team/ann", &user(42)).unwrap());
    db.rename_table("users", "people").unwrap();
    let bob: FKey<User> = within(&db, "people", |w| {
        w.store("team/bob", &user(30)).unwrap();

        w.link("team/bob").unwrap().unwrap()
    });

    let w = pets.write().unwrap();
    w.store("kim", &pet(&bob)).unwrap();
    for (name, age) in [("rex", 42), ("kim", 30)] {
        let pet: Pet = w.load(name).unwrap().unwrap();
        assert_eq!(followed!(w, &pet["owner"], name).unwrap(), user(age), "{name}");
    }

    // It follows on in both, whatever it writes in its own table.
    assert!(w.rm("rex").unwrap());
    assert_eq!(w.follow(&ann).unwrap(), user(42));
    w.commit().unwrap();

    let case = "an older snapshot";
    assert_eq!(followed!(older, &ann, case).unwrap(), user(41));
    assert_not_found(followed!(older, &bob, case), &bob, Some("users"), case);

    // Its database is free for another writer, and once every snapshot is dropped, for a compaction.
    drop(older);
    within(&db, "people", |w| assert!(w.rm("team/bob").unwrap()));
    assert_dead(&db, &bob, Some("people"), "removed since");
    db.compact().unwrap();
}

#[test]
fn a_writer_links_to_the_values_of_a_table_that_it_creates() {
    // Once a table was renamed, each new one has a number for identifier.
    for numbered in [false, true] {
        let (db, ann) = linked();
        if numbered {
            db.rename_table("pets", "animals").unwrap();
        }

        let table = db.open_table("new").unwrap();
        let write = |age: i64| {
            let w = table.write().unwrap();
            w.store("eve", &user(age)).unwrap();
            let eve: FKey<User> = w.link("eve").unwrap().unwrap();
            w.store("pet", &pet(&eve)).unwrap();

            assert_eq!(followed!(w, &eve, "its own table").unwrap(), user(age));
            assert_eq!(followed!(w, &ann, "another table").unwrap(), user(41));

            (w, eve)
        };

        // The table of a transaction that is dropped is never there.
        // The next one to be created takes its number, if it had one, and holds nothing of the key of the value.
        let (w, lost) = write(1);
        drop(w);
        for (txn, found) in each_follow(&db, &lost) {
            assert_matches!(found, Err(AdbError::LinkedValueNotFound { key, .. }) if key == lost.key(), "{txn}");
        }

        let (w, eve) = write(2);
        w.commit().unwrap();
        assert_leads(&db, &eve, &user(2), "committed");
        assert_dead(&db, &lost, Some("new"), "dropped, and another table is there");
    }
}

/// Asserts what `$txn`, a transaction of the table `users` of [`linked`], links to: the user `$ann`.
macro_rules! assert_links {
    ($txn:expr, $ann:expr) => {{
        let (txn, ann): (_, &FKey<User>) = (&$txn, $ann);
        let [team, elsewhere] = ["team", "nowhere"].map(|dir| txn.rooted(dir).unwrap());
        let [root, dir, key] = ["", "team", "team/ann"].map(|path| txn.key_of(path).unwrap().unwrap());

        // The path, the key or a link of the file, from the table or from a view.
        for found in [
            txn.link("team/ann"),
            txn.link(&APath::parse("team/ann").unwrap()),
            txn.link(key),
            txn.link(Location::from(key)),
            txn.link(ann),
            txn.link(ann.cast::<String>()),
            team.link("ann"),
            team.link(key),
            team.link(ann),
            team.rooted("ann").unwrap().link(""),
            team.rooted("ann").unwrap().link(key),
            team.rooted("ann").unwrap().link(ann),
        ] {
            assert_eq!(found.unwrap().as_ref(), Some(ann));
        }

        // Nothing is there, or what is there is out of the view.
        for found in [
            txn.link("nobody"),
            txn.link("team/ann/below"),
            txn.link(AKey::generate()),
            team.link("team/ann"),
            team.link(root),
            elsewhere.link(""),
            elsewhere.link(key),
            elsewhere.link(ann),
        ] {
            assert_eq!(found.unwrap(), None::<FKey<User>>);
        }

        // A directory holds no value.
        for found in [
            txn.link::<User>("team"),
            txn.link(""),
            txn.link(dir),
            txn.link(root),
            team.link(""),
            team.link(dir),
        ] {
            assert_matches!(
                found,
                Err(AdbError::CannotAccess(message)) if message.ends_with("is a directory, not a file")
            );
        }
    }};
}

#[test]
fn a_link_is_made_of_a_file_however_it_is_found() {
    let (db, ann) = linked();
    let users = db.open_table("users").unwrap();
    assert_links!(users.read().unwrap(), &ann);
    assert_links!(users.write().unwrap(), &ann);

    // It is the same one once the table has another name.
    db.rename_table("users", "people").unwrap();
    assert_links!(users.read().unwrap(), &ann);
    assert_links!(users.write().unwrap(), &ann);

    // From another table, a link alone makes it, and through no view.
    let pets = db.open_table("pets").unwrap();
    let (r, w) = (pets.read().unwrap(), pets.write().unwrap());
    for found in [r.link(&ann), w.link(&ann)] {
        assert_eq!(found.unwrap().as_ref(), Some(&ann));
    }
    for found in [
        r.link(ann.key()),
        w.link(ann.key()),
        r.rooted("").unwrap().link(&ann),
        w.rooted("").unwrap().link(&ann),
    ] {
        assert_eq!(found.unwrap(), None::<FKey<User>>);
    }
    drop((r, w));

    // Nothing stands at the root of a table before anything is stored there.
    let fresh = db.open_table("never written").unwrap();
    assert_eq!(fresh.read().unwrap().link::<User>("").unwrap(), None);

    let w = fresh.write().unwrap();
    assert_eq!(w.link::<User>("").unwrap(), None);
    w.store("ann", &user(41)).unwrap();
    assert_matches!(w.link::<User>(""), Err(AdbError::CannotAccess(_)));
}

#[test]
fn a_link_tells_the_path_of_its_value_in_its_own_table_alone() {
    let (db, ann) = linked();

    // What a snapshot of the table `name`, a writer of it, then a view of `team` of either tell.
    let paths = |name: &str| {
        let table = db.open_table(name).unwrap();
        let (r, w) = (table.read().unwrap(), table.write().unwrap());

        [
            r.path_of(&ann),
            w.path_of(&ann),
            r.rooted("team").unwrap().path_of(&ann),
            w.rooted("team").unwrap().path_of(&ann),
        ]
    };
    let assert_paths = |name: &str, expected: [Option<&str>; 2], case: &str| {
        let [of_table, of_view] = expected.map(|path| path.map(|path| APath::parse(path).unwrap()));

        for (path, told) in paths(name).into_iter().zip([&of_table, &of_table, &of_view, &of_view]) {
            assert_eq!(path.unwrap(), *told, "{case}");
        }

        // A path of another table would lead there to something else.
        for path in paths("pets") {
            assert_matches!(path, Err(AdbError::CannotAccess(_)), "{case}");
        }
    };

    assert_paths("users", [Some("team/ann"), Some("ann")], "stored");
    within(&db, "users", |w| w.mv("team/ann", "staff/ann").unwrap());
    assert_paths("users", [Some("staff/ann"), None], "moved out of the view");
    db.rename_table("users", "people").unwrap();
    assert_paths("people", [Some("staff/ann"), None], "in a renamed table");

    // Each write takes the path as it comes.
    within(&db, "people", |w| {
        w.mv(w.path_of(&ann).unwrap().unwrap(), "team/new/ann").unwrap();
        w.store(w.path_of(&ann).unwrap().unwrap(), &user(42)).unwrap();
    });
    assert_paths("people", [Some("team/new/ann"), Some("new/ann")], "moved by its path");
    assert_leads(&db, &ann, &user(42), "stored over by its path");

    within(&db, "people", |w| {
        assert!(w.rm(w.path_of(&ann).unwrap().unwrap()).unwrap());
    });
    assert_paths("people", [None, None], "removed");

    assert!(db.delete_table("people").unwrap());
    for path in paths("pets") {
        assert_matches!(path, Err(AdbError::CannotAccess(_)));
    }
}

#[test]
fn a_link_loads_its_value_as_the_type_that_it_tells() {
    let (db, ann) = linked();
    let value = Value::Node(BTreeMap::from([(String::from("age"), Value::Leaf(Scalar::I64(41)))]));

    // Nothing checks the type before the link is followed.
    let users = db.open_table("users").unwrap();
    let text: FKey<String> = users.read().unwrap().link("team/ann").unwrap().unwrap();

    for (txn, found) in each_follow(&db, &text) {
        assert_matches!(found, Err(AdbError::UnexpectedNode { .. }), "{txn}");
    }

    // Any other read is told its own type, or needs none.
    for name in ["users", "pets"] {
        let r = db.open_table(name).unwrap().read().unwrap();

        assert_eq!(r.load(&text).unwrap(), Some(user(41)), "{name}");
        assert_eq!(r.load_value(&text).unwrap().as_ref(), Some(&value), "{name}");
        assert_eq!(r.get_as::<i64>(&text, "age").unwrap(), Some(41), "{name}");
    }
    assert_leads(&db, &text.cast::<User>(), &user(41), "cast back");
    assert_leads(&db, &ann.cast(), &value, "as whatever it is");

    // Another type may be stored there afterwards, which the link then fails to load.
    within(&db, "users", |w| w.store("team/ann", &String::from("late")).unwrap());
    assert_leads(&db, &text, &String::from("late"), "stored over by a text");
    for (txn, found) in each_follow(&db, &ann) {
        assert_matches!(found, Err(AdbError::UnexpectedNode { .. }), "{txn}");
    }
}

#[test]
fn a_link_that_a_text_tells_leads_to_what_has_its_key() {
    let link = |table: &str, key: AKey| -> FKey<User> { format!("fkey:{table}:{}", Uuid::from(key)).parse().unwrap() };

    let (db, ann) = linked();
    assert_eq!(link("users", ann.key()), ann);
    assert_leads(&db, &link("users", ann.key()), &user(41), "its own");

    assert_dead(&db, &link("users", AKey::generate()), Some("users"), "of no key");
    assert_dead(&db, &link("pets", ann.key()), Some("pets"), "of a key of another table");
    assert_dead(&db, &link("nowhere", ann.key()), None, "of no table");
    assert_dead(&db, &link("nowhere", AKey::ROOT), None, "of the root of no table");
    assert_dead(&db, &link("$table-0", ann.key()), None, "of no table yet");

    // A key leads to a directory through such a text alone.
    let r = db.open_table("users").unwrap().read().unwrap();
    let team = r.key_of("team").unwrap().unwrap();
    drop(r);

    for key in [AKey::ROOT, team] {
        for (txn, found) in each_follow(&db, &link("users", key)) {
            assert_matches!(found, Err(AdbError::CannotAccess(_)), "{key}, {txn}");
        }
    }

    // The table is told by the name that it was created under.
    db.rename_table("users", "people").unwrap();
    assert_leads(
        &db,
        &link("users", ann.key()),
        &user(41),
        "by the first name of its table",
    );
    assert_dead(&db, &link("people", ann.key()), None, "by the name that its table took");
}

#[cfg(feature = "serde")]
#[test]
fn a_link_that_serde_stored_is_followed_as_any_other() {
    #[derive(serde::Serialize, serde::Deserialize)]
    struct Kennel {
        owner: FKey<User>,
        dogs:  Vec<Option<FKey<Pet>>>,
    }

    let (db, ann) = linked();
    let rex: FKey<Pet> = {
        let r = db.open_table("pets").unwrap().read().unwrap();

        r.link("rex").unwrap().unwrap()
    };

    within(&db, "kennels", |w| {
        w.store_serde_value(
            "k",
            &Kennel {
                owner: ann,
                dogs:  vec![None, Some(rex)],
            },
        )
        .unwrap();
    });

    let r = db.open_table("kennels").unwrap().read().unwrap();
    let kennel: Kennel = r.load_serde_value("k").unwrap().unwrap();
    assert_eq!(r.follow(&kennel.owner).unwrap(), user(41));

    let rex = r.follow(kennel.dogs[1].as_ref().unwrap()).unwrap();
    assert_eq!(rex["owner"], kennel.owner);
}

/// The file of a database may lose the name of a table, or hold a record that cannot be read.
#[test]
fn a_link_to_a_table_whose_name_cannot_be_read_fails_to_be_followed() {
    let (_dir, path) = tmp_db();
    let (ann, rex): (FKey<User>, FKey<Pet>) = {
        let db = ArborDb::create(&path).unwrap();
        within(&db, "first", |w| w.store("v", &1_i64).unwrap());
        assert!(db.delete_table("first").unwrap());

        // The two tables have a number each: `users` then `pets`.
        let ann = fill(&db);
        let r = db.open_table("pets").unwrap().read().unwrap();

        (ann, r.link("rex").unwrap().unwrap())
    };

    // The name of the one is lost.
    set_metadata(&path, NAMES, Some(&names_record(2, &[("$table-1", "pets")])));
    {
        let db = ArborDb::open(&path).unwrap();
        let pets = db.open_table("pets").unwrap();
        let r = pets.read().unwrap();

        assert_eq!(r.follow(&rex).unwrap(), pet(&ann));
        assert_matches!(
            r.follow(&ann),
            Err(AdbError::Corrupt(message)) if message == "the table '$table-0' has no name"
        );

        let w = pets.write().unwrap();
        assert_eq!(w.follow(&rex).unwrap(), pet(&ann));
        assert_matches!(w.follow(&ann), Err(AdbError::Corrupt(_)));
    }

    // What follows the name of the other one cannot be read: a handle is opened all the same.
    set_metadata(&path, NAMES, Some(&names_record(2, &[("$table-1", "pets"), ("", "")])));
    let db = ArborDb::open(&path).unwrap();
    let r = db.open_table("pets").unwrap().read().unwrap();
    assert_eq!(r.follow(&rex).unwrap(), pet(&ann));
    assert_matches!(r.follow(&ann), Err(AdbError::Corrupt(_)));

    // Nor does a link that leads to nothing tell of a table whose name it cannot read.
    let lost: FKey<User> = {
        let uuid = Uuid::from(AKey::generate());

        format!("fkey:$table-1:{uuid}").parse().unwrap()
    };
    assert_matches!(r.follow(&lost), Err(AdbError::Corrupt(_)));

    // A read that may answer that it finds nothing has no name to tell.
    assert_eq!(r.load::<User>(&lost).unwrap(), None);
    assert!(!r.exists(&lost).unwrap());
}

#[test]
fn threads_follow_links_through_one_transaction() {
    let db = ArborDb::create_in_memory().unwrap();
    let links: Vec<(FKey<User>, i64)> = (0..8)
        .flat_map(|table| {
            within(&db, &format!("t{table}"), |w| {
                let ages = 100 * table..100 * table + 20;

                ages.map(|age| {
                    w.store(format!("users/{age}"), &user(age)).unwrap();

                    (w.link(format!("users/{age}")).unwrap().unwrap(), age)
                })
                .collect::<Vec<_>>()
            })
        })
        .collect();

    // Each of them starts elsewhere, for several to be the first one that goes to a table.
    let r = db.open_table("t0").unwrap().read().unwrap();
    let w = db.open_table("new").unwrap().write().unwrap();
    thread::scope(|scope| {
        for n in 0..4 {
            let (r, w, links) = (&r, &w, &links);

            scope.spawn(move || {
                for (link, age) in links.iter().cycle().skip(20 * n).take(2 * links.len()) {
                    assert_eq!(r.follow(link).unwrap(), user(*age));
                    assert_eq!(w.follow(link).unwrap(), user(*age));
                }
            });
        }
    });
}

/// Threads create, rename and delete two tables over and over, while others follow links to their values.
/// Each value is a number that no other one ever is, whichever table holds it: a link leads to its own,
/// or to nothing once it is gone, and a snapshot goes on with the one answer that it gave first.
#[test]
fn a_link_leads_to_its_own_value_or_to_nothing_whatever_other_threads_do() {
    const NAMES: [&str; 2] = ["a", "b"];
    const ROUNDS: usize = 300;

    let db = ArborDb::create_in_memory().unwrap();
    let stores = AtomicBool::new(true);

    // Stores `number` in the table `name`, unless that one is deleted meanwhile,
    // then the link to it, in the table `links`, which lists the last ones at its end.
    let store = |name: &str, number: usize| -> AdbResult<()> {
        let w = db.open_table(name)?.write()?.with_durability(Durability::None);
        w.store(format!("v/{number}"), &number)?;
        let link: FKey<usize> = w.link(format!("v/{number}"))?.unwrap();
        w.commit()?;

        let w = db.open_table("links")?.write()?.with_durability(Durability::None);
        w.store(format!("{number:06}"), &link)?;
        w.commit()
    };

    // Follows the last links that a new snapshot finds.
    let follow = || {
        let r = db.open_table("links").unwrap().read().unwrap();

        for entry in r.ls("").unwrap().iter().rev().take(8) {
            let number: usize = entry.name().parse().unwrap();
            let link: FKey<usize> = r.load(entry.name()).unwrap().unwrap();

            let found = match r.follow(&link) {
                Ok(found) => Some(found),
                Err(AdbError::LinkedValueNotFound {
                    key,
                    ..
                }) if key == link.key() => None,
                Err(error) => panic!("{number}: {error}"),
            };
            assert!(found.is_none_or(|found| found == number), "{found:?} for {number}");

            thread::yield_now();
            assert_eq!(r.follow(&link).ok(), found, "{number}, again");
            assert_eq!(r.load(&link).unwrap(), found, "{number}, by a load");
        }
    };

    thread::scope(|scope| {
        for _ in 0..3 {
            scope.spawn(|| {
                while stores.load(Ordering::Acquire) {
                    follow();
                }
            });
        }

        scope.spawn(|| {
            for round in 0..ROUNDS {
                let [name, new_name] = [round, round + 1].map(|n| NAMES[n % 2]);

                assert_matches!(
                    db.rename_table(name, new_name),
                    Ok(()) | Err(AdbError::TableNotFound { .. } | AdbError::TableExists { .. })
                );
            }
        });

        // Less often than the others write: some of the last links lead to nothing, and some do not.
        scope.spawn(|| {
            while stores.load(Ordering::Acquire) {
                for name in NAMES {
                    db.delete_table(name).unwrap();
                }

                thread::sleep(Duration::from_millis(5));
            }
        });

        for round in 0..ROUNDS {
            assert_matches!(
                store(NAMES[round % 2], round),
                Ok(()) | Err(AdbError::TableNotFound { .. })
            );
        }
        stores.store(false, Ordering::Release);
    });

    // Now that the others ended, the last link leads to its value, until its table goes.
    store("a", ROUNDS).unwrap();
    let last = |db: &ArborDb| -> AdbResult<usize> {
        let r = db.open_table("links")?.read()?;

        r.follow(&r.load(format!("{ROUNDS:06}"))?.unwrap())
    };
    assert_matches!(last(&db), Ok(ROUNDS));
    follow();

    assert!(db.delete_table("a").unwrap());
    assert_matches!(
        last(&db),
        Err(AdbError::LinkedValueNotFound {
            table: None,
            ..
        })
    );
    follow();
}

/// Types that the derive reads, whose fields are links.
#[cfg(feature = "derive")]
mod derived {
    use super::*;

    /// A person, who links to others of the type.
    #[derive(AData, Clone, Debug, PartialEq)]
    struct Person {
        name:    String,
        boss:    Option<FKey<Person>>,
        friends: Vec<FKey<Person>>,
    }

    /// What some code needs of a person.
    #[derive(AData, Debug, PartialEq)]
    struct Named {
        name: String,
    }

    #[test]
    fn values_that_link_to_one_another_are_followed_one_at_a_time() {
        let db = ArborDb::create_in_memory().unwrap();
        let person = |name: &str, boss: Option<&FKey<Person>>, friends: &[&FKey<Person>]| Person {
            name:    String::from(name),
            boss:    boss.cloned(),
            friends: friends.iter().map(|friend| (*friend).clone()).collect(),
        };

        // Ann is her own boss, and that of Bob: each is the friend of the other.
        let (ann, bob) = within(&db, "people", |w| {
            w.store("ann", &person("Ann", None, &[])).unwrap();
            let ann: FKey<Person> = w.link("ann").unwrap().unwrap();

            w.store("bob", &person("Bob", Some(&ann), &[&ann])).unwrap();
            let bob: FKey<Person> = w.link("bob").unwrap().unwrap();

            w.store("ann", &person("Ann", Some(&ann), &[&bob])).unwrap();

            (ann, bob)
        });

        let r = db.open_table("people").unwrap().read().unwrap();
        let mut met = vec![ann.clone()];
        for _ in 0..100 {
            let last = r.follow(met.last().unwrap()).unwrap();
            assert_eq!(last.boss.as_ref(), Some(&ann));

            met.push(last.friends[0].clone());
        }
        assert!(met.iter().step_by(2).all(|person| *person == ann));
        assert!(met.iter().skip(1).step_by(2).all(|person| *person == bob));

        // A link loads as another type the fields that this one names.
        let named = r.follow(&bob.cast::<Named>()).unwrap();
        assert_eq!(
            named,
            Named {
                name: String::from("Bob"),
            }
        );
    }
}

/// A link that is followed is one more read of its value, and nothing else is read with it.
#[cfg(feature = "entry-timestamps")]
#[test]
fn a_link_that_is_followed_is_an_access_of_its_value_alone() {
    /// When the user, its directory, then the pet that links to it were last read.
    fn accessed(db: &ArborDb) -> [i64; 3] {
        [("users", "team/ann"), ("users", "team"), ("pets", "rex")].map(|(table, path)| {
            let r = db.open_table(table).unwrap().read().unwrap();

            r.times(path).unwrap().unwrap().accessed().as_millisecond()
        })
    }

    /// Begins a snapshot of the table `name`, which `read` reads, then flushes what it leaves.
    fn snapshot(db: &ArborDb, name: &str, read: impl FnOnce(&ReadTxn)) {
        read(&db.open_table(name).unwrap().read().unwrap());
        db.flush_access_times().unwrap();
    }

    type Read = fn(&ArborDb, &FKey<User>);
    let reads: [(&str, bool, Read); 9] = [
        ("a snapshot of its table", true, |db, ann| {
            snapshot(db, "users", |r| drop(r.follow(ann).unwrap()));
        }),
        ("a snapshot of another table", true, |db, ann| {
            snapshot(db, "pets", |r| drop(r.follow(ann).unwrap()));
        }),
        // The commit persists what its own transaction read.
        ("a writer of its table", true, |db, ann| {
            within(db, "users", |w| drop(w.follow(ann).unwrap()));
        }),
        ("a writer of another table", true, |db, ann| {
            within(db, "pets", |w| drop(w.follow(ann).unwrap()));
        }),
        ("a writer that is dropped", true, |db, ann| {
            drop(db.open_table("pets").unwrap().write().unwrap().follow(ann).unwrap());
            db.flush_access_times().unwrap();
        }),
        ("a link that is made", false, |db, ann| {
            snapshot(db, "users", |r| {
                assert_eq!(r.link("team/ann").unwrap().as_ref(), Some(ann));
            });
        }),
        ("a link that a writer makes", false, |db, ann| {
            within(db, "users", |w| {
                assert_eq!(w.link("team/ann").unwrap().as_ref(), Some(ann))
            });
        }),
        ("a link that is only held", false, |db, _| {
            snapshot(db, "pets", |r| assert!(r.exists("rex").unwrap()));
        }),
        ("a link that leads to nothing", false, |db, ann| {
            let lost: FKey<User> = ann.to_string().replace("users", "nowhere").parse().unwrap();
            snapshot(db, "users", |r| assert!(r.follow(&lost).is_err()));
        }),
    ];

    let (db, ann) = linked();
    for (read, is_access, run) in reads {
        let before = accessed(&db);
        thread::sleep(Duration::from_millis(5));
        run(&db, &ann);
        let after = accessed(&db);

        assert_eq!(after[0] > before[0], is_access, "{read}: {before:?}, {after:?}");
        assert_eq!(after[1..], before[1..], "{read}");
    }
}

/// On a protected database, a link gives no right: whoever follows it reads what a `load` of its value would.
#[cfg(feature = "permissions")]
mod protected {
    use std::path::Path;

    use redb::{Database, ReadableTable, TableDefinition};

    use arbordb::acl::{AclClass, Rights};

    use super::*;

    /// The users, each of whom has its name for password. The guest gives none.
    const USERS: [&str; 3] = ["master", "alice", ""];

    /// Protects the database that `create` creates, and returns the handle of its master, beside three links
    /// to the users that its table `users` holds: `open/ann`, open to everyone, then `open/dan`, a file closed
    /// to all but the master, and `closed/bob`, a file open to everyone in a directory that is closed so.
    fn fill_protected(db: ArborDb) -> (ArborDb, [FKey<User>; 3]) {
        let master = db.change_password("master").unwrap();
        master.add_user("alice", "alice", false).unwrap();

        let links = within(&master, "users", |w| {
            let links = [("open/ann", 41), ("open/dan", 50), ("closed/bob", 30)].map(|(path, age)| {
                w.store(path, &user(age)).unwrap();

                w.link(path).unwrap().unwrap()
            });
            for path in ["open/dan", "closed"] {
                w.set_acl(path, AclClass::Other, Rights::None).unwrap();
            }

            links
        });
        within(&master, "pets", |w| w.store("rex", &pet(&links[0])).unwrap());

        (master, links)
    }

    /// The database that `guest` leads to, as `user` opens it.
    fn open_as(guest: &ArborDb, user: &str) -> ArborDb {
        match user {
            "" => guest.clone(),
            user => guest.clone().with_authentication(user, user).unwrap(),
        }
    }

    #[test]
    fn a_link_is_followed_with_the_rights_of_a_load() {
        // The handle that the promotion leaves behind is one of the guest.
        let guest = ArborDb::create_in_memory().unwrap();
        let (_, [ann, dan, bob]) = fill_protected(guest.clone());
        let lost: FKey<User> = "fkey:users:00000000-0000-0000-0000-000000000007".parse().unwrap();
        let nowhere: FKey<User> = "fkey:nowhere:00000000-0000-0000-0000-000000000007".parse().unwrap();

        for name in USERS {
            let db = open_as(&guest, name);
            let case = format!("'{name}'");
            assert_leads(&db, &ann, &user(41), &case);
            assert_dead(&db, &lost, Some("users"), &case);
            assert_dead(&db, &nowhere, None, &case);

            let r = db.open_table("users").unwrap().read().unwrap();
            for (link, path, age) in [(&dan, "open/dan", 50), (&bob, "closed/bob", 30)] {
                if name == "master" {
                    assert_leads(&db, link, &user(age), &case);
                    assert_eq!(r.link(path).unwrap().as_ref(), Some(link));

                    continue;
                }

                for (txn, found) in each_follow(&db, link) {
                    assert_matches!(found, Err(AdbError::PermissionDenied(_)), "{path}, {txn}, {case}");
                }

                // Nor may such a user make the link.
                assert_matches!(r.link::<User>(path), Err(AdbError::PermissionDenied(_)));
                assert_matches!(r.link::<User>(link.key()), Err(AdbError::PermissionDenied(_)));
            }
        }
    }

    #[test]
    fn a_change_of_the_rights_reaches_whoever_follows_a_link_afterwards() {
        let guest = ArborDb::create_in_memory().unwrap();
        let (master, [ann, dan, _]) = fill_protected(guest.clone());
        let alice = open_as(&guest, "alice");

        // The snapshot reads the rights of the version that it began at, and follows the links by them.
        let before = alice.open_table("pets").unwrap().read().unwrap();
        within(&master, "users", |w| {
            w.set_acl("open/ann", AclClass::Other, Rights::None).unwrap();
            w.set_acl("open/dan", AclClass::Other, Rights::Access).unwrap();
        });

        assert_eq!(before.follow(&ann).unwrap(), user(41));
        assert_matches!(before.follow(&dan), Err(AdbError::PermissionDenied(_)));

        assert_leads(&alice, &dan, &user(50), "opened since");
        for (txn, found) in each_follow(&alice, &ann) {
            assert_matches!(found, Err(AdbError::PermissionDenied(_)), "{txn}");
        }
    }

    /// The root of each table has the same key: what a transaction checked of the one tells nothing of the other.
    #[test]
    fn a_link_to_a_value_that_was_altered_outside_the_library_is_found_out() {
        /// Changes the last byte of the entry of `key`, in the table `users` of the file at `path`,
        /// as whoever may write the file can, but has no key to seal it.
        fn alter(path: &Path, key: AKey) {
            let db = Database::open(path).unwrap();
            let txn = db.begin_write().unwrap();
            {
                let mut users = txn.open_table(TableDefinition::<u128, &[u8]>::new("users")).unwrap();
                let mut entry = users.get(u128::from(key)).unwrap().unwrap().value().to_vec();
                *entry.last_mut().unwrap() ^= 1;
                users.insert(u128::from(key), entry.as_slice()).unwrap();
            }
            txn.commit().unwrap();
        }

        // The value, then the names that the root holds, on the way to it.
        for altered in ["open/ann", ""] {
            let (_dir, path) = tmp_db();
            let (ann, key) = {
                let (master, [ann, ..]) = fill_protected(ArborDb::create(&path).unwrap());
                let r = master.open_table("users").unwrap().read().unwrap();

                (ann, r.key_of(altered).unwrap().unwrap())
            };
            alter(&path, key);

            let guest = ArborDb::open(&path).unwrap();
            for name in USERS {
                let db = open_as(&guest, name);
                let case = format!("'{altered}', '{name}'");

                // No directory refuses the master, whom the link leads straight to the entry of the file.
                if name == "master" && altered.is_empty() {
                    assert_leads(&db, &ann, &user(41), &case);
                    continue;
                }

                for (txn, found) in each_follow(&db, &ann) {
                    assert_matches!(found, Err(AdbError::Tampered(_)), "{txn}, {case}");
                }
            }
        }
    }

    #[test]
    fn a_read_only_handle_records_no_access_of_the_links_that_it_follows() {
        let guest = ArborDb::create_in_memory().unwrap();
        let (master, [ann, ..]) = fill_protected(guest.clone());
        let accessed = || {
            let r = master.open_table("users").unwrap().read().unwrap();

            r.times("open/ann").unwrap().unwrap().accessed()
        };

        let before = accessed();
        thread::sleep(Duration::from_millis(5));
        for table in ["users", "pets"] {
            let r = guest.open_table(table).unwrap().read().unwrap();
            assert_eq!(r.follow(&ann).unwrap(), user(41));
        }
        master.flush_access_times().unwrap();
        assert_eq!(accessed(), before);
    }
}
