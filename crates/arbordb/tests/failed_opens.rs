//! An open that fails tells why, by a variant of [`AdbError`] on which an application acts:
//! it names nothing of the storage engine, and reads no text, which changes with the language of the system.
//!
//! The database is already open, the system finds no file there, or refuses it, the file holds no database,
//! or a damaged one, or one in another version of the format of the engine, or one to repair.

mod common;
mod read_only_file;

use std::{
    assert_matches,
    env,
    fs,
    io::ErrorKind,
    path::{Path, PathBuf},
    process::{self, Command},
};

use arbordb::{AdbError, AdbResult, ArborDb};

use common::assert_already_open;
use read_only_file::ReadOnlyFile;

/// How many bytes the file of a database begins with that tell it from any other file.
const MAGIC: usize = 9;

/// How many bytes of the file the engine reads before any page.
const HEADER: usize = 320;

/// Where the header holds the version of the format of the engine: once for each of its two last commits.
const VERSIONS: [usize; 2] = [64, 192];

/// The variable that tells [`another_program`] what to do.
const PART: &str = "ARBORDB_TESTS_PART";

/// The variable that tells it the path of the database.
const DATABASE: &str = "ARBORDB_TESTS_DATABASE";

/// What it stores in its last commit, where it stops with the database open.
const LAST: &str = "the text of the last commit";

/// A throwaway path for a database file, which no file holds yet.
fn tmp_db() -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("db.redb");

    (dir, path)
}

/// Creates a database at `path`, which holds a count, and hands it out, still open.
fn counted(path: &Path) -> ArborDb {
    let db = ArborDb::create(path).unwrap();

    let w = db.open_table("t").unwrap().write().unwrap();
    w.store::<i64>("count", &1).unwrap();
    w.commit().unwrap();

    db
}

/// The count that `db` holds.
fn count(db: &ArborDb) -> Option<i64> {
    db.open_table("t").unwrap().read().unwrap().load("count").unwrap()
}

/// The text of the last commit, where `db` holds it.
fn last(db: &ArborDb) -> Option<String> {
    db.open_table("t").unwrap().read().unwrap().load("last").unwrap()
}

/// The bytes of a database that was closed, and the path where a test may write them, altered.
fn closed_db() -> (tempfile::TempDir, PathBuf, Vec<u8>) {
    let (dir, path) = tmp_db();
    drop(counted(&path));
    let bytes = fs::read(&path).unwrap();

    (dir, path, bytes)
}

/// Runs [`another_program`] in a process of its own, where it plays `part` with the database at `path`.
#[track_caller]
fn in_another_program(part: &str, path: &Path) {
    let played = Command::new(env::current_exe().unwrap())
        .args(["--exact", "another_program", "--nocapture"])
        .env(PART, part)
        .env(DATABASE, path)
        .output()
        .unwrap();

    assert!(
        played.status.success(),
        "{part}: {}",
        String::from_utf8_lossy(&played.stderr)
    );
}

/// The program that [`in_another_program`] runs. Among the other tests, it has no part to play.
#[test]
fn another_program() {
    let Some(path) = env::var_os(DATABASE).map(PathBuf::from) else {
        return;
    };

    match env::var(PART).unwrap().as_str() {
        "open it" => {
            assert_already_open(ArborDb::open(&path));
            assert_already_open(ArborDb::create(&path));
        }

        "stop with it open" => {
            let db = counted(&path);

            let w = db.open_table("t").unwrap().write().unwrap();
            w.store("last", &String::from(LAST)).unwrap();
            w.commit().unwrap();

            // The process ends at once, and closes nothing.
            process::exit(0);
        }

        part => panic!("no such part: {part}"),
    }
}

/// Asserts that the system failed `opened` by an error of that `kind`.
#[track_caller]
fn assert_failed_by_the_system(opened: AdbResult<ArborDb>, kind: ErrorKind) {
    assert_matches!(opened.map(drop), Err(AdbError::Io(error)) if error.kind() == kind);
}

#[test]
fn a_database_that_is_open_says_so_to_this_program_and_to_another_one() {
    let (_dir, path) = tmp_db();
    let db = counted(&path);

    assert_already_open(ArborDb::open(&path));
    assert_already_open(ArborDb::create(&path));
    in_another_program("open it", &path);

    // A process that may not write the file is told the same, rather than that the system refuses it.
    {
        let _file = ReadOnlyFile::new(&path);
        assert_already_open(ArborDb::open(&path));
    }

    // Once it is closed, the next open has it.
    drop(db);
    assert_eq!(count(&ArborDb::open(&path).unwrap()), Some(1));
}

#[test]
fn handles_opened_read_only_share_the_file_and_keep_it_from_an_open_that_may_write_it() {
    let (_dir, path, _) = closed_db();

    let readers = {
        let file = ReadOnlyFile::new(&path);
        if !file.refuses_writes() {
            // A privileged process writes the file all the same: each open has it alone.
            return;
        }

        [ArborDb::open(&path).unwrap(), ArborDb::open(&path).unwrap()]
    };

    assert_already_open(ArborDb::open(&path));
    for reader in &readers {
        assert!(reader.is_readonly());
        assert_eq!(count(reader), Some(1));
    }

    drop(readers);
    assert!(!ArborDb::open(&path).unwrap().is_readonly());
}

#[test]
fn a_file_or_a_directory_that_is_missing_is_told_by_the_error_of_the_system() {
    let (dir, path) = tmp_db();
    assert_failed_by_the_system(ArborDb::open(&path), ErrorKind::NotFound);

    // `create` makes the file, but not the directory that would hold it.
    let nowhere = dir.path().join("none").join("db.redb");
    assert_failed_by_the_system(ArborDb::open(&nowhere), ErrorKind::NotFound);
    assert_failed_by_the_system(ArborDb::create(&nowhere), ErrorKind::NotFound);

    drop(ArborDb::create(&path).unwrap());
    assert!(ArborDb::open(&path).is_ok());
}

#[test]
fn a_directory_in_place_of_the_file_is_a_failure_of_the_system() {
    let dir = tempfile::tempdir().unwrap();

    // Its kind is that of each system: a refused access on Windows, and a directory on the others.
    for opened in [ArborDb::open(dir.path()), ArborDb::create(dir.path())] {
        assert_matches!(opened.map(drop), Err(AdbError::Io(_)));
    }
}

#[test]
fn a_file_that_holds_no_database_says_so_and_is_left_as_it_is() {
    let (_dir, path) = tmp_db();
    let text = b"A text, and no database. ".repeat(400);

    for bytes in [&b""[..], b"short", &text] {
        fs::write(&path, bytes).unwrap();
        assert_matches!(ArborDb::open(&path).map(drop), Err(AdbError::NotADatabase));

        // Of an empty file, `create` makes a database.
        if !bytes.is_empty() {
            assert_matches!(ArborDb::create(&path).map(drop), Err(AdbError::NotADatabase));
        }

        assert_eq!(fs::read(&path).unwrap(), bytes);
    }
}

#[test]
fn a_file_that_was_cut_short_is_corrupted_wherever_it_was_cut() {
    let (_dir, path, sound) = closed_db();

    for length in (1..HEADER).chain((HEADER..sound.len()).step_by(1_021)) {
        fs::write(&path, &sound[..length]).unwrap();
        let opened = ArborDb::open(&path).map(drop);

        if length < MAGIC {
            // Too little is left to tell it from any other file.
            assert_matches!(opened, Err(AdbError::NotADatabase), "{length} bytes");
        } else {
            assert_matches!(opened, Err(AdbError::Corrupt(_)), "{length} bytes");
        }
    }
}

#[test]
fn a_damaged_header_passes_for_no_failure_of_the_system_nor_of_the_engine() {
    let (_dir, path, sound) = closed_db();
    let mut corrupted = 0;

    for place in 0..HEADER {
        let mut bytes = sound.clone();
        bytes[place] ^= 0xFF;
        fs::write(&path, &bytes).unwrap();

        match ArborDb::open(&path).map(drop) {
            Err(AdbError::Corrupt(_)) => corrupted += 1,
            Err(AdbError::NotADatabase) => assert!(place < MAGIC, "byte {place}"),
            Err(AdbError::SchemaMismatch(_)) => assert!(VERSIONS.contains(&place), "byte {place}"),
            // The engine reads nothing there, or falls back on the commit before the last one.
            Ok(()) => {}
            Err(error) => panic!("byte {place}: {error:?}"),
        }
    }

    assert!(corrupted > 100, "{corrupted} places alone");
}

#[test]
fn another_version_of_the_format_of_the_engine_is_told_as_such_and_as_no_damage() {
    let (_dir, path, sound) = closed_db();

    // An earlier version, and a later one: an application that took it for a damage
    // would restore a backup over what its later release wrote.
    for version in [2, 4] {
        let mut bytes = sound.clone();
        for place in VERSIONS {
            assert_eq!(bytes[place], 3, "the engine has another version, or holds it elsewhere");
            bytes[place] = version;
        }
        fs::write(&path, &bytes).unwrap();

        assert_matches!(
            ArborDb::open(&path).map(drop),
            Err(AdbError::SchemaMismatch(_)),
            "version {version}"
        );
    }
}

#[test]
fn a_database_that_a_program_left_open_is_repaired_only_where_its_file_may_be_written() {
    let (_dir, path) = tmp_db();
    in_another_program("stop with it open", &path);

    {
        let file = ReadOnlyFile::new(&path);
        if file.refuses_writes() {
            assert_matches!(ArborDb::open(&path).map(drop), Err(AdbError::RepairRequired));
        }
    }

    // An open that may write the file repairs it, and loses nothing.
    assert_eq!(last(&ArborDb::open(&path).unwrap()).as_deref(), Some(LAST));

    // From then on, one that may not write it reads it.
    let file = ReadOnlyFile::new(&path);
    let db = ArborDb::open(&path).unwrap();
    assert_eq!(db.is_readonly(), file.refuses_writes());
    assert_eq!((count(&db), last(&db).as_deref()), (Some(1), Some(LAST)));
}

#[test]
fn a_repair_goes_back_to_the_commit_before_the_last_one_where_that_one_is_damaged_and_tells_nothing() {
    let (_dir, path) = tmp_db();
    in_another_program("stop with it open", &path);

    let mut bytes = fs::read(&path).unwrap();
    let places: Vec<usize> = (0..bytes.len())
        .filter(|&place| bytes[place..].starts_with(LAST.as_bytes()))
        .collect();
    assert!(!places.is_empty());

    for place in places {
        bytes[place] ^= 0xFF;
    }
    fs::write(&path, &bytes).unwrap();

    // The engine takes it for a commit that the program had no time to end.
    let db = ArborDb::open(&path).unwrap();
    assert_eq!((count(&db), last(&db)), (Some(1), None));
}
