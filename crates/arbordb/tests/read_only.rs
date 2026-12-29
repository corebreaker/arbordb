//! A database file that the process may not write opens read-only.
//!
//! Where the system refuses to let the process write the file (a file it may not write,
//! or one on a read-only mount or medium), [`ArborDb::open`] opens the database read-only:
//! every handle that shares it reads it, the guest of a protected database included,
//! but refuses every write, whatever its principal ([`ArborDb::is_readonly`]),
//! with [`PermissionDenied`](AdbError::PermissionDenied), even where the write would change nothing.
//! Opening an existing database commits nothing to it, so that the open needs no right to write the file.
//! [`ArborDb::create`] never opens a file read-only: it fails there.
//!
//! The system lets a privileged user write a read-only file all the same:
//! there, the database opens to be written, and the tests check that instead.

use std::{
    assert_matches,
    collections::BTreeMap,
    fs::{self, OpenOptions, Permissions},
    path::{Path, PathBuf},
};

use arbordb::{
    index::{AIndexed, IndexColumn, IndexDef},
    path::VPath,
    AdbError,
    AdbResult,
    ArborDb,
    Table,
};

/// A note: a count, which an index keys.
type Note = BTreeMap<String, i64>;

/// The pattern of the indexed notes.
const NOTES: &str = "notes/*";

/// The message with which a database opened read-only refuses a write.
const READ_ONLY: &str = "the database is open read-only";

fn note(count: i64) -> Note {
    BTreeMap::from([(String::from("count"), count)])
}

/// An index of the notes, by their count.
fn index(name: &str) -> IndexDef {
    let columns = vec![IndexColumn::asc(VPath::root().child_name("count"))];

    IndexDef::new(String::from(name), String::from(NOTES), columns, false)
}

/// A type that declares no index.
struct Plain;

impl AIndexed for Plain {
    fn index_defs(_: &str) -> Vec<IndexDef> {
        Vec::new()
    }
}

/// The file of a database, which the system keeps read-only for as long as this guard lives.
struct ReadOnlyFile {
    /// The path of the file.
    path:     PathBuf,
    /// The permissions of the file before it was made read-only, which the guard gives back.
    original: Permissions,
}

impl ReadOnlyFile {
    /// Makes the file at `path` read-only.
    fn new(path: &Path) -> Self {
        let original = fs::metadata(path).unwrap().permissions();

        let mut read_only = original.clone();
        read_only.set_readonly(true);
        fs::set_permissions(path, read_only).unwrap();

        Self {
            path: path.to_path_buf(),
            original,
        }
    }

    /// Whether the system refuses to let the process write the file, as it does unless the process is privileged.
    fn refuses_writes(&self) -> bool {
        OpenOptions::new().write(true).open(&self.path).is_err()
    }
}

impl Drop for ReadOnlyFile {
    fn drop(&mut self) {
        // Every system then lets the file be removed with its directory.
        let _ = fs::set_permissions(&self.path, self.original.clone());
    }
}

/// A throwaway database file.
fn tmp_db() -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("db.redb");

    (dir, path)
}

/// Stores the note `notes/a` through `db`, whose index `by_count` keys it.
fn fill(db: &ArborDb) {
    let table = db.open_table("t").unwrap();
    table.create_index(&index("by_count")).unwrap();

    let w = table.write().unwrap();
    w.store("notes/a", &note(1)).unwrap();
    w.commit().unwrap();
}

/// Reads the note through `table`, and finds it through its index.
fn read_note(table: &Table) {
    let r = table.read().unwrap();

    assert_eq!(r.load::<Note>("notes/a").unwrap(), Some(note(1)));
    assert_eq!(r.find::<Note>("by_count", &[]).unwrap(), [note(1)]);
}

/// Every write that a handle may ask of `db`, each beside its name: a write transaction on the table of the note,
/// the registration, the deletion and the repair of its indexes, and the rename and the deletion of a table,
/// whether they would change any or not, the compaction, the flush of the access times, with none buffered,
/// and the change of a password.
fn writes(db: &ArborDb) -> Vec<(&'static str, AdbResult<()>)> {
    let table = db.open_table("t").unwrap();

    #[allow(unused_mut)]
    let mut calls = vec![
        ("write", table.write().map(|_| ())),
        ("create_index", table.create_index(&index("by_other"))),
        ("create_index (no-op)", table.create_index(&index("by_count"))),
        ("ensure_index", table.ensure_index(&index("by_other"))),
        ("ensure_index (no-op)", table.ensure_index(&index("by_count"))),
        ("delete_index", table.delete_index("by_count").map(|_| ())),
        ("delete_index (no-op)", table.delete_index("by_other").map(|_| ())),
        ("create_indexes (no-op)", table.create_indexes::<Plain>(NOTES)),
        ("ensure_indexes (no-op)", table.ensure_indexes::<Plain>(NOTES)),
        ("delete_indexes (no-op)", table.delete_indexes::<Plain>().map(|_| ())),
        ("repair_index (no-op)", table.repair_index("by_count").map(|_| ())),
        ("rename_table", db.rename_table("t", "other")),
        ("rename_table (no table)", db.rename_table("none", "other")),
        ("delete_table", db.delete_table("t").map(|_| ())),
        ("delete_table (no-op)", db.delete_table("none").map(|_| ())),
        ("compact", db.compact().map(|_| ())),
    ];

    #[cfg(feature = "entry-timestamps")]
    calls.push(("flush_access_times", db.flush_access_times()));

    #[cfg(feature = "permissions")]
    calls.push(("change_password", db.clone().change_password("new-pw").map(|_| ())));

    calls
}

/// Checks that every call of `calls` was refused, as a database opened read-only refuses a write.
fn assert_refused(calls: Vec<(&'static str, AdbResult<()>)>) {
    for (call, refused) in calls {
        assert_matches!(refused, Err(AdbError::PermissionDenied(message)) if message == READ_ONLY, "{call}");
    }
}

#[test]
fn a_database_whose_file_is_read_only_opens_read_only() {
    let (_dir, path) = tmp_db();
    fill(&ArborDb::create(&path).unwrap());

    {
        let file = ReadOnlyFile::new(&path);
        let db = ArborDb::open(&path).unwrap();

        // Read-only exactly where the system refuses to let the process write the file.
        assert_eq!(db.is_readonly(), file.refuses_writes());
        if !db.is_readonly() {
            return;
        }

        // Every handle that shares the database reads it, and checks its index, and is refused every write.
        for db in [db.clone(), db] {
            assert!(db.is_readonly());

            let table = db.open_table("t").unwrap();
            read_note(&table);
            assert!(table.check_index("by_count").unwrap().is_sound());

            assert_refused(writes(&db));
        }
    }

    // Once the file may be written again, it opens to be written, as it was.
    let db = ArborDb::open(&path).unwrap();
    assert!(!db.is_readonly());

    let table = db.open_table("t").unwrap();
    assert!(table.has_index("by_count").unwrap());
    assert!(!table.has_index("by_other").unwrap());
    read_note(&table);
}

#[test]
fn create_never_opens_read_only_a_file_that_the_process_may_not_write() {
    let (_dir, path) = tmp_db();
    fill(&ArborDb::create(&path).unwrap());

    let file = ReadOnlyFile::new(&path);
    if !file.refuses_writes() {
        // A privileged process writes the file all the same: `create` opens it to be written.
        assert!(!ArborDb::create(&path).unwrap().is_readonly());

        return;
    }

    // `create` fails where `open` opens the database read-only.
    let refused = ArborDb::create(&path).err();
    assert_matches!(refused, Some(AdbError::Engine(_)));
    assert!(ArborDb::open(&path).unwrap().is_readonly());
}

#[cfg(feature = "permissions")]
#[test]
fn a_guest_reads_a_protected_database_whose_file_is_read_only() {
    let (_dir, path) = tmp_db();

    // The master stores the note, and publishes the public key of the database.
    let trusted = {
        let master = ArborDb::create(&path).unwrap().change_password("pw").unwrap();
        fill(&master);

        master.pubkey().unwrap()
    };

    let file = ReadOnlyFile::new(&path);
    if !file.refuses_writes() {
        // A privileged process writes the file all the same: its guest is read-only, as on any other file.
        return;
    }

    // The guest pins the trusted key, and reads the note, whose signature it verifies.
    let guest = ArborDb::open(&path).unwrap().with_pubkey(trusted).unwrap();
    assert!(guest.is_readonly());

    read_note(&guest.open_table("t").unwrap());
    assert_refused(writes(&guest));

    // The master, authenticated on another open of the file, which the guest holds open as well,
    // reads it too, but writes nothing either, not even as an administrator.
    let master = ArborDb::open_with_authentication(&path, "master", "pw").unwrap();
    assert!(master.is_readonly());
    assert_eq!(master.current_user(), Some("master"));

    read_note(&master.open_table("t").unwrap());

    let mut calls = writes(&master);
    calls.push(("add_user", master.add_user("bob", "bob-pw", false)));
    calls.push(("add_group", master.add_group("readers")));
    assert_refused(calls);
}
