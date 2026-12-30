//! A transaction keeps its database open for as long as it lives.
//!
//! A function may hand out a snapshot, and a thread go on reading one, once every handle of the database is gone,
//! each [`ArborDb`] and each [`Table`](arbordb::Table): the snapshot answers as it does beside them,
//! and a writer commits. The database closes once the last of its handles and of its transactions is dropped.
//! Its file, locked until then, may be opened again, and keeps no room for what was removed from it.
//!
//! What a snapshot holds of its database depends on the features of the build:
//! these tests are built with every set of them.

mod common;

use std::{
    assert_matches,
    collections::BTreeMap,
    fmt::Debug,
    fs,
    path::{Path, PathBuf},
    sync::mpsc,
    thread,
};

use arbordb::{
    data::{Leaf, Scalar},
    entry::{Entry, EntryKind},
    export::{JsonExporter, YamlExporter},
    index::{IndexColumn, IndexDef},
    path::{APath, VPath},
    txn::{FoundEntry, ReadTxn, RootedRead},
    AKey,
    AdbResult,
    ArborDb,
    Durability,
    FKey,
};

#[cfg(feature = "permissions")]
use arbordb::acl::AclClass;

use common::assert_already_open;

/// A note: a count, which an index keys.
type Note = BTreeMap<String, i64>;

/// Opens a database that holds what [`fill`] stores. Its caches hold nothing yet, so that a snapshot reads the engine.
type Open = Box<dyn Fn() -> ArborDb>;

/// A read of a snapshot, which hands back its answer as text.
type Read = fn(&ReadTxn) -> AdbResult<String>;

fn note(count: i64) -> Note {
    BTreeMap::from([(String::from("count"), count)])
}

/// A throwaway path for a database file.
fn tmp_db() -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("db.redb");

    (dir, path)
}

/// Stores the notes `notes/a` and `notes/b`, which the index `by_count` keys, and their total,
/// then the link to a note of another table.
fn fill(db: &ArborDb) {
    let w = db.open_table("others").unwrap().write().unwrap();
    w.store("c", &note(3)).unwrap();
    let c: FKey<Note> = w.link("c").unwrap().unwrap();
    w.commit().unwrap();

    let table = db.open_table("t").unwrap();
    let columns = vec![IndexColumn::asc(VPath::root().child_name("count"))];
    let by_count = IndexDef::new(String::from("by_count"), String::from("notes/*"), columns, false);
    table.create_index(&by_count).unwrap();

    let w = table.write().unwrap();
    w.store("notes/a", &note(1)).unwrap();
    w.store("notes/b", &note(2)).unwrap();
    w.store::<i64>("total", &3).unwrap();
    w.store("link", &c).unwrap();
    w.commit().unwrap();
}

/// Each kind of database whose handles a snapshot may outlive, beside the call that opens one.
/// Their files are in `dir`.
fn databases(dir: &Path) -> Vec<(&'static str, Open)> {
    let in_memory = || {
        let db = ArborDb::create_in_memory().unwrap();
        fill(&db);

        db
    };

    let path = dir.join("file.redb");
    fill(&ArborDb::create(&path).unwrap());

    #[allow(unused_mut)]
    let mut databases: Vec<(&'static str, Open)> = vec![
        ("in memory", Box::new(in_memory)),
        ("in a file", Box::new(move || ArborDb::open(&path).unwrap())),
    ];

    // The guest of a protected database checks the ACL and the signature of each a-node that it reads.
    #[cfg(feature = "permissions")]
    {
        let path = dir.join("protected.redb");
        fill(&ArborDb::create(&path).unwrap().change_password("pw").unwrap());

        databases.push(("protected", Box::new(move || ArborDb::open(&path).unwrap())));
    }

    databases
}

/// Every read of a snapshot, and every one of a rooted view of it, each beside its name.
///
/// The keys of the a-nodes differ from one database in memory to the next: no answer tells one.
fn reads() -> Vec<(&'static str, Read)> {
    fn text(answer: AdbResult<impl Debug>) -> AdbResult<String> {
        Ok(format!("{:?}", answer?))
    }

    fn total(leaf: Option<Leaf<'static, i64>>) -> AdbResult<i64> {
        leaf.unwrap().get()
    }

    fn listed(entries: Vec<Entry>) -> Vec<(String, EntryKind)> {
        entries
            .iter()
            .map(|entry| (String::from(entry.name()), entry.kind()))
            .collect()
    }

    fn told(entries: Vec<FoundEntry>) -> Vec<(APath, Vec<Scalar>)> {
        entries
            .iter()
            .map(|entry| (entry.path().clone(), entry.columns().to_vec()))
            .collect()
    }

    fn notes(r: &ReadTxn) -> AdbResult<RootedRead<'_>> {
        r.rooted("notes")
    }

    fn key(r: &ReadTxn) -> AdbResult<AKey> {
        Ok(r.key_of("notes/a")?.unwrap())
    }

    fn link(r: &ReadTxn) -> AdbResult<FKey<Note>> {
        Ok(r.link("notes/a")?.unwrap())
    }

    /// The link to the note of another table.
    fn far_link(r: &ReadTxn) -> AdbResult<FKey<Note>> {
        Ok(r.load("link")?.unwrap())
    }

    const ONE: &[Scalar] = &[Scalar::I64(1)];

    #[allow(unused_mut)]
    let mut reads: Vec<(&'static str, Read)> = vec![
        ("load", |r| text(r.load::<Note>("notes/a"))),
        ("load_value", |r| text(r.load_value("notes/a"))),
        ("fetch", |r| text(r.fetch("total").and_then(total))),
        ("get", |r| text(r.get("notes/a", "count"))),
        ("get_as", |r| text(r.get_as::<i64>("notes/a", "count"))),
        ("kind", |r| text(r.kind("notes/a"))),
        ("exists", |r| text(r.exists("notes/a"))),
        ("ls", |r| text(r.ls("notes").map(listed))),
        ("key_of", |r| text(r.key_of("notes/a").map(|key| key.is_some()))),
        ("path_of", |r| text(r.path_of(key(r)?))),
        ("load by a key", |r| text(r.load::<Note>(key(r)?))),
        ("link", |r| text(r.link::<Note>("notes/a").map(|link| link.is_some()))),
        ("follow", |r| text(r.follow(&link(r)?))),
        ("follow to another table", |r| text(r.follow(&far_link(r)?))),
        ("load by a link", |r| text(r.load::<Note>(&link(r)?))),
        ("load by a link to another table", |r| {
            text(r.load::<Note>(&far_link(r)?))
        }),
        ("path_of a link", |r| text(r.path_of(&link(r)?))),
        ("find", |r| text(r.find::<Note>("by_count", ONE))),
        ("query", |r| text(r.query("by_count").reversed().run::<Note>())),
        ("query keys", |r| {
            text(r.query("by_count").run_keys().map(|keys| keys.len()))
        }),
        ("query paths", |r| text(r.query("by_count").run_paths())),
        ("query entries", |r| text(r.query("by_count").run_entries().map(told))),
        ("query count", |r| text(r.query("by_count").count())),
        ("export_to_json", |r| text(r.export_to_json("notes/a", None))),
        ("export_to_yaml", |r| text(r.export_to_yaml("notes/a"))),
        ("rooted load", |r| text(notes(r)?.load::<Note>("a"))),
        ("rooted load_value", |r| text(notes(r)?.load_value("a"))),
        ("rooted fetch", |r| text(r.rooted("")?.fetch("total").and_then(total))),
        ("rooted get", |r| text(notes(r)?.get("a", "count"))),
        ("rooted get_as", |r| text(notes(r)?.get_as::<i64>("a", "count"))),
        ("rooted kind", |r| text(notes(r)?.kind("a"))),
        ("rooted exists", |r| text(notes(r)?.exists("a"))),
        ("rooted ls", |r| text(notes(r)?.ls("").map(listed))),
        ("rooted key_of", |r| {
            text(notes(r)?.key_of("a").map(|key| key.is_some()))
        }),
        ("rooted path_of", |r| text(notes(r)?.path_of(key(r)?))),
        ("rooted load by a key", |r| text(notes(r)?.load::<Note>(key(r)?))),
        ("rooted load by a link", |r| text(notes(r)?.load::<Note>(&link(r)?))),
        ("rooted link", |r| {
            text(notes(r)?.link::<Note>("a").map(|link| link.is_some()))
        }),
        ("rooted find", |r| text(notes(r)?.find::<Note>("by_count", ONE))),
        ("rooted query", |r| text(notes(r)?.query("by_count").run::<Note>())),
        ("rooted keys", |r| {
            text(notes(r)?.query("by_count").run_keys().map(|keys| keys.len()))
        }),
        ("rooted paths", |r| text(notes(r)?.query("by_count").run_paths())),
        ("rooted export_to_json", |r| text(notes(r)?.export_to_json("a", None))),
        ("rooted export_to_yaml", |r| text(notes(r)?.export_to_yaml("a"))),
    ];

    #[cfg(feature = "serde")]
    {
        reads.push(("load_serde_value", |r| text(r.load_serde_value::<Note>("notes/a"))));
        reads.push(("rooted load_serde_value", |r| {
            text(notes(r)?.load_serde_value::<Note>("a"))
        }));
    }

    // The times themselves differ from one database in memory to the next.
    #[cfg(feature = "entry-timestamps")]
    {
        reads.push(("times", |r| text(r.times("notes/a").map(|times| times.is_some()))));
        reads.push(("rooted times", |r| {
            text(notes(r)?.times("a").map(|times| times.is_some()))
        }));
    }

    #[cfg(feature = "permissions")]
    {
        reads.push(("get_acl", |r| text(r.get_acl("notes/a", AclClass::User))));
        reads.push(("owner", |r| text(r.owner("notes/a"))));
        reads.push(("groups", |r| text(r.groups("notes/a"))));
        reads.push(("rooted get_acl", |r| text(notes(r)?.get_acl("a", AclClass::User))));
        reads.push(("rooted owner", |r| text(notes(r)?.owner("a"))));
        reads.push(("rooted groups", |r| text(notes(r)?.groups("a"))));
    }

    reads
}

#[test]
fn a_snapshot_answers_every_read_once_every_handle_of_its_database_is_gone() {
    let dir = tempfile::tempdir().unwrap();

    for (database, open) in databases(dir.path()) {
        for (name, read) in reads() {
            let expected = {
                let table = open().open_table("t").unwrap();
                let r = table.read().unwrap();

                read(&r).unwrap()
            };

            // The handles go with the statement that begins the snapshot, which has read nothing yet.
            let r = open().open_table("t").unwrap().read().unwrap();
            assert_matches!(read(&r), Ok(answer) if answer == expected, "{name}, {database}");
        }
    }
}

#[test]
fn a_thread_reads_on_once_another_one_dropped_the_last_handle() {
    let dir = tempfile::tempdir().unwrap();

    for (database, open) in databases(dir.path()) {
        let table = open().open_table("t").unwrap();
        let r = table.read().unwrap();
        let (dropped, last_handle) = mpsc::channel();

        // The snapshot has opened the table of the notes by then, but neither of those that an index query reads.
        let reader = thread::spawn(move || {
            assert_eq!(r.load::<Note>("notes/a").unwrap(), Some(note(1)));
            last_handle.recv().unwrap();

            r.find::<Note>("by_count", &[])
        });

        drop(table);
        dropped.send(()).unwrap();

        let found = reader.join().unwrap();
        assert_matches!(found, Ok(found) if found == [note(1), note(2)], "{database}");
    }
}

#[test]
fn a_writer_commits_or_rolls_back_once_every_handle_of_its_database_is_gone() {
    let (_dir, path) = tmp_db();
    fill(&ArborDb::create(&path).unwrap());

    let begin = || ArborDb::open(&path).unwrap().open_table("t").unwrap().write().unwrap();

    let w = begin();
    w.store("notes/a", &note(10)).unwrap();
    assert_eq!(w.find::<Note>("by_count", &[]).unwrap(), [note(2), note(10)]);
    w.commit().unwrap();

    let w = begin();
    w.rm("notes").unwrap();
    drop(w);

    let table = ArborDb::open(&path).unwrap().open_table("t").unwrap();
    let r = table.read().unwrap();
    assert_eq!(r.find::<Note>("by_count", &[]).unwrap(), [note(2), note(10)]);
}

#[test]
fn a_database_closes_with_the_last_of_its_transactions() {
    let (_dir, path) = tmp_db();
    fill(&ArborDb::create(&path).unwrap());

    let open = || ArborDb::open(&path).unwrap().open_table("t").unwrap();

    // Each snapshot keeps it open, whichever goes first.
    let table = open();
    let first = table.read().unwrap();
    let last = table.read().unwrap();

    // Nothing but the close of the database writes this commit to the disk.
    let w = table.write().unwrap().with_durability(Durability::None);
    w.store::<i64>("total", &30).unwrap();
    w.commit().unwrap();

    drop(table);
    assert_already_open(ArborDb::open(&path));
    drop(first);
    assert_already_open(ArborDb::open(&path));
    assert_eq!(last.load::<i64>("total").unwrap(), Some(3));
    drop(last);

    // So does a writer.
    let w = open().write().unwrap();
    assert_already_open(ArborDb::open(&path));
    assert_eq!(w.load::<i64>("total").unwrap(), Some(30));
    w.commit().unwrap();

    // An accessor holds its own copy of the value, and nothing of the database.
    let table = open();
    let total: Leaf<'static, i64> = table.read().unwrap().fetch("total").unwrap().unwrap();
    drop(table);
    assert!(ArborDb::open(&path).is_ok());
    assert_eq!(total.get().unwrap(), 30);
}

/// The engine frees the room of a removed value once no snapshot sees the value any more. So a database that closed
/// under a snapshot, or under a table that one opened, would leave a file as large as if nothing had been removed.
#[test]
fn a_database_that_a_snapshot_closes_leaves_no_room_in_its_file_for_what_was_removed() {
    /// How many bytes the removed value takes.
    const REMOVED: usize = 8 << 20;

    /// The size of the file that the database at `path`, which `create` creates, leaves once a snapshot closes it:
    /// one of the table `from`, which follows a link to the value, in its own table or in another one.
    fn left(from: &str, create: impl FnOnce(&Path) -> ArborDb) -> u64 {
        let (_dir, path) = tmp_db();
        let db = create(&path);
        let table = db.open_table("t").unwrap();

        let w = table.write().unwrap();
        w.store("big", &"x".repeat(REMOVED)).unwrap();
        let big: FKey<String> = w.link("big").unwrap().unwrap();
        w.commit().unwrap();

        // The snapshot sees the value, and opens every table that a read takes.
        let r = db.open_table(from).unwrap().read().unwrap();
        assert_eq!(r.follow(&big).unwrap().len(), REMOVED);

        let w = table.write().unwrap();
        w.rm("big").unwrap();
        w.commit().unwrap();
        assert!(fs::metadata(&path).unwrap().len() > REMOVED as u64);

        drop((db, table));
        assert_already_open(ArborDb::open(&path));
        drop(r);

        fs::metadata(&path).unwrap().len()
    }

    for from in ["t", "another table"] {
        let size = left(from, |path| ArborDb::create(path).unwrap());
        assert!(size < REMOVED as u64 / 8, "{size} bytes, from {from}");

        #[cfg(feature = "permissions")]
        {
            let size = left(from, |path| {
                ArborDb::create(path).unwrap().change_password("pw").unwrap()
            });
            assert!(size < REMOVED as u64 / 8, "{size} bytes, protected, from {from}");
        }
    }
}

/// A writer reads the other tables through a snapshot of its own, which must not outlive its commit:
/// the engine would keep the room of what the transaction removed.
#[test]
fn a_writer_that_followed_a_link_leaves_no_room_in_the_file_for_what_it_removed() {
    const REMOVED: usize = 8 << 20;

    let (_dir, path) = tmp_db();
    {
        let db = ArborDb::create(&path).unwrap();
        fill(&db);

        let w = db.open_table("t").unwrap().write().unwrap();
        w.store("big", &"x".repeat(REMOVED)).unwrap();
        w.commit().unwrap();
    }

    // The writer is the last one to hold the database, which its commit closes.
    let w = ArborDb::open(&path).unwrap().open_table("t").unwrap().write().unwrap();
    let c: FKey<Note> = w.load("link").unwrap().unwrap();
    assert_eq!(w.follow(&c).unwrap(), note(3));
    assert!(w.rm("big").unwrap());
    assert_already_open(ArborDb::open(&path));
    w.commit().unwrap();

    let size = fs::metadata(&path).unwrap().len();
    assert!(size < REMOVED as u64 / 8, "{size} bytes");

    // One that is dropped closes the database as well.
    let w = ArborDb::open(&path).unwrap().open_table("t").unwrap().write().unwrap();
    assert_eq!(w.follow(&c).unwrap(), note(3));
    drop(w);
    assert!(ArborDb::open(&path).is_ok());
}
