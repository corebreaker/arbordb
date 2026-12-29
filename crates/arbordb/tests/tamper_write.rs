//! Write-path integrity: a mutation that reads an existing value or descends through
//! a directory re-verifies that a-node's keyed MAC first, so a blob altered outside the
//! library (an attacker with only redb, no integrity key) is caught with
//! [`AdbError::Tampered`] before the write proceeds.

#![cfg(feature = "permissions")]

mod raw_entries;

use std::{
    assert_matches,
    path::{Path, PathBuf},
};

use redb::{Database, ReadableTable, TableDefinition};

use arbordb::{
    data::{Leaf, Scalar},
    export::JsonExporter,
    index::{IndexColumn, IndexDef},
    path::VPath,
    AdbError,
    ArborDb,
    Value,
};

/// The data table backing the `"t"` table — an `AKey` (`u128`) to an entry blob.
const DATA: TableDefinition<u128, &'static [u8]> = TableDefinition::new("t");

fn tmp() -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("db.redb");

    (dir, path)
}

/// Creates a protected database with one nested file, using distinctive names so the
/// raw tamper can find the directory blob and the file blob unambiguously.
fn seed(path: &Path) {
    let db = ArborDb::create(path).unwrap().change_password("pw").unwrap();
    let table = db.open_table("t").unwrap();

    let w = table.write().unwrap();
    w.store_value(
        "dir_alpha/file_beta",
        &Value::Leaf(Scalar::Str(String::from("payload_gamma"))),
    )
    .unwrap();
    w.commit().unwrap();
}

/// Flips the last byte of the first data-table entry whose blob contains `needle` —
/// exactly the reach an attacker holding only redb (and not the integrity key) has.
fn tamper_entry_containing(path: &Path, needle: &[u8]) {
    let db = Database::open(path).unwrap();
    let txn = db.begin_write().unwrap();
    {
        let mut table = txn.open_table(DATA).unwrap();

        let mut found = None;
        for item in table.iter().unwrap() {
            let (key, value) = item.unwrap();
            if value.value().windows(needle.len()).any(|window| window == needle) {
                found = Some(key.value());
                break;
            }
        }

        let key = found.expect("no data entry contained the needle");
        if let Some(mut data) = table.get_mut(key).unwrap() {
            let mut bytes = data.value().to_vec();
            let last = bytes.len() - 1;
            bytes[last] ^= 0x01;
            data.insert(bytes.as_slice()).unwrap();
        }
    }
    txn.commit().unwrap();
}

#[test]
fn a_write_reading_a_tampered_file_value_is_rejected() {
    let (_dir, path) = tmp();
    seed(&path);

    // Alter the file's own value blob.
    tamper_entry_containing(&path, b"payload_gamma");

    let db = ArborDb::open_with_authentication(&path, "master", "pw").unwrap();
    let table = db.open_table("t").unwrap();
    let w = table.write().unwrap();

    // Copying the file reads its (now-altered) value blob and re-verifies it first.
    assert_matches!(
        w.cp("dir_alpha/file_beta", "dir_alpha/copy"),
        Err(AdbError::Tampered(_))
    );
}

#[test]
fn every_read_of_a_tampered_file_through_a_write_is_rejected() {
    let (_dir, path) = tmp();
    seed(&path);

    // Alter the file's own value blob.
    tamper_entry_containing(&path, b"payload_gamma");

    let db = ArborDb::open_with_authentication(&path, "master", "pw").unwrap();
    let table = db.open_table("t").unwrap();
    let w = table.write().unwrap();

    // Each read verifies the entry it borrows before reading any of it, its kind included.
    let file = "dir_alpha/file_beta";
    assert_matches!(w.load_value(file), Err(AdbError::Tampered(_)));
    assert_matches!(w.load::<Value>(file), Err(AdbError::Tampered(_)));
    assert_matches!(w.get(file, ""), Err(AdbError::Tampered(_)));
    assert_matches!(w.kind(file), Err(AdbError::Tampered(_)));
    assert_matches!(w.exists(file), Err(AdbError::Tampered(_)));
    assert_matches!(
        w.fetch::<Leaf<'static, String>>(file).map(drop),
        Err(AdbError::Tampered(_))
    );
    assert_matches!(w.export_to_json(file, None), Err(AdbError::Tampered(_)));

    // A listing reads its children's kinds alone, without verifying them.
    assert_eq!(w.ls("dir_alpha").unwrap().len(), 1);
}

#[test]
fn a_write_descending_through_a_tampered_directory_is_rejected() {
    let (_dir, path) = tmp();
    seed(&path);

    // Alter the directory blob (it holds the child name "file_beta").
    tamper_entry_containing(&path, b"file_beta");

    let db = ArborDb::open_with_authentication(&path, "master", "pw").unwrap();
    let table = db.open_table("t").unwrap();
    let w = table.write().unwrap();

    // A read on the write transaction runs the enforced directory walk, verifying each
    // directory it descends through — the altered blob's MAC no longer matches.
    assert_matches!(w.load_value("dir_alpha/file_beta"), Err(AdbError::Tampered(_)));

    // Storing a new file under the directory descends through it via the write context,
    // which likewise re-verifies the directory first.
    assert_matches!(
        w.store_value("dir_alpha/new_file", &Value::Leaf(Scalar::I32(1))),
        Err(AdbError::Tampered(_))
    );
}

/// The entry of an a-node records the directory that holds it: a move to another one writes the entry again,
/// and seals it again. One altered outside the library must not take a seal that way.
#[test]
fn a_move_has_no_tampered_a_node_sealed() {
    let cases = [
        (&b"payload_gamma"[..], "dir_alpha/file_beta", "dir_delta/file"),
        (b"payload_gamma", "dir_alpha/file_beta", "dir_alpha/renamed"),
        (b"file_beta", "dir_alpha", "dir_delta/dir"),
        (b"file_beta", "dir_alpha", "dir_renamed"),
    ];

    for (needle, src, dst) in cases {
        let (_dir, path) = tmp();
        seed(&path);
        tamper_entry_containing(&path, needle);
        let before = raw_entries::entries(&path, "t");

        // A new name in the same directory writes the entry of that one alone, as each move does where no entry
        // records a directory: the altered one stays as it is, under the seal that it does not match.
        let within = |path: &str| path.rsplit_once('/').map(|(dir, _)| dir.to_string());
        let refused = raw_entries::RECORDS_PARENTS && within(src) != within(dst);

        let db = ArborDb::open_with_authentication(&path, "master", "pw").unwrap();
        let table = db.open_table("t").unwrap();
        {
            let w = table.write().unwrap();
            let moved = w.mv(src, dst);

            if refused {
                assert_matches!(moved, Err(AdbError::Tampered(_)), "{src} to {dst}");
            } else {
                moved.unwrap();
            }

            w.commit().unwrap();
        }

        // Wherever the a-node stands now, what reads it is refused.
        let r = table.read().unwrap();
        assert_matches!(r.kind(if refused { src } else { dst }), Err(AdbError::Tampered(_)));
        drop((r, table, db));

        if refused {
            assert_eq!(raw_entries::entries(&path, "t"), before, "{src} to {dst}");
        }
    }
}

#[test]
fn a_mkdir_of_a_tampered_directory_is_rejected_whether_or_not_an_index_covers_it() {
    for indexed in [false, true] {
        let (_dir, path) = tmp();
        seed(&path);

        // An index over the directory's children makes `mkdir` find the directory before it would create it.
        if indexed {
            let db = ArborDb::open_with_authentication(&path, "master", "pw").unwrap();
            let by_value = IndexDef::new(
                String::from("by_value"),
                String::from("dir_alpha/*"),
                vec![IndexColumn::asc(VPath::root())],
                false,
            );

            db.open_table("t").unwrap().create_index(&by_value).unwrap();
        }

        // Alter the directory blob (it holds the child name "file_beta").
        tamper_entry_containing(&path, b"file_beta");

        let db = ArborDb::open_with_authentication(&path, "master", "pw").unwrap();
        let table = db.open_table("t").unwrap();
        let w = table.write().unwrap();

        // The directory is already there, so `mkdir` creates nothing, but it verifies the directory it reaches first.
        assert_matches!(w.mkdir("dir_alpha"), Err(AdbError::Tampered(_)), "indexed: {indexed}");
    }
}
