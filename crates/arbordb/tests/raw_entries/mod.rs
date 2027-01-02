//! The entries of a-nodes, as the raw engine sees them, for the tests that read them, or alter them, through redb
//! alone.
//!
//! An entry is a tag, which tells a directory from a file, then the key of the parent of the a-node,
//! the directory that holds it, but in a database of the format of ArborDb 1.0,
//! then what the directory holds, or the value of the file.
//! The tests run on databases of that format under `--cfg arbordb_format_1`.

#![allow(dead_code)] // Each test file takes what it needs of them.

use std::{collections::BTreeMap, path::Path};

use redb::{Database, ReadableDatabase, ReadableTable, TableDefinition};

/// The key of the root directory, which is its own parent.
pub const ROOT: u128 = 0;

/// Whether the entries of a database that the tests create record the parents of their a-nodes.
pub const RECORDS_PARENTS: bool = !cfg!(arbordb_format_1);

/// The entry of the file that holds the value of `blob`, in directory `parent`.
pub fn file(parent: u128, blob: &[u8]) -> Vec<u8> {
    [head(1, parent).as_slice(), blob].concat()
}

/// The entry of a directory of `children`, each a name and a key, by name, in directory `parent`:
/// a count, then the offset and the length of the name of each child, and its key, then the names.
pub fn directory(parent: u128, children: &[(&str, u128)]) -> Vec<u8> {
    let mut entry = head(0, parent);
    entry.extend((children.len() as u32).to_be_bytes());

    let mut name_at = 4 + 24 * children.len() as u32;
    for (name, akey) in children {
        entry.extend(name_at.to_be_bytes());
        entry.extend((name.len() as u32).to_be_bytes());
        entry.extend(akey.to_be_bytes());
        name_at += name.len() as u32;
    }

    for (name, _) in children {
        entry.extend(name.as_bytes());
    }

    entry
}

/// The head of an entry of this `kind`, a directory (0) or a file (1), in directory `parent`.
fn head(kind: u8, parent: u128) -> Vec<u8> {
    if RECORDS_PARENTS {
        [&[kind + 2][..], &parent.to_be_bytes()].concat()
    } else {
        vec![kind]
    }
}

/// Whether `entry` is that of a file.
pub fn is_file(entry: &[u8]) -> bool {
    entry[0] % 2 == 1
}

/// The parent that `entry` records, or `None` where it records none.
pub fn parent(entry: &[u8]) -> Option<u128> {
    let recorded = &entry[1..payload_at(entry)];

    (!recorded.is_empty()).then(|| u128::from_be_bytes(recorded.try_into().unwrap()))
}

/// Where what follows the head of `entry` starts.
pub fn payload_at(entry: &[u8]) -> usize {
    if entry[0] < 2 { 1 } else { 17 }
}

/// The children of a directory, from its entry: the name of each, and its key.
pub fn children(entry: &[u8]) -> Vec<(String, u128)> {
    assert!(!is_file(entry));

    let children = &entry[payload_at(entry)..];
    let u32_at = |at: usize| u32::from_be_bytes(children[at..at + 4].try_into().unwrap()) as usize;

    (0..u32_at(0))
        .map(|n| 4 + 24 * n)
        .map(|at| {
            let name = &children[u32_at(at)..][..u32_at(at + 4)];
            let akey = children[at + 8..at + 24].try_into().unwrap();

            (String::from_utf8(name.to_vec()).unwrap(), u128::from_be_bytes(akey))
        })
        .collect()
}

/// Every entry of the table `table` of the database file at `path`, by the key of its a-node.
pub fn entries(path: &Path, table: &str) -> BTreeMap<u128, Vec<u8>> {
    let db = Database::open(path).unwrap();
    let data = TableDefinition::<u128, &[u8]>::new(table);
    let data = db.begin_read().unwrap().open_table(data).unwrap();

    data.iter()
        .unwrap()
        .map(|entry| entry.unwrap())
        .map(|(akey, entry)| (akey.value(), entry.value().to_vec()))
        .collect()
}

/// Puts `entries` in the table `table` of the database file at `path`, each in place of the one that has its key.
pub fn put(path: &Path, table: &str, entries: impl IntoIterator<Item = (u128, Vec<u8>)>) {
    let db = Database::open(path).unwrap();
    let txn = db.begin_write().unwrap();
    {
        let mut table = txn.open_table(TableDefinition::<u128, &[u8]>::new(table)).unwrap();
        for (akey, entry) in entries {
            table.insert(akey, entry.as_slice()).unwrap();
        }
    }

    txn.commit().unwrap();
}

/// Asserts that the directories of `entries` make a tree, which holds each of their a-nodes once,
/// and that each entry records the parent of its a-node, or none of them does, as `recorded` tells.
#[track_caller]
pub fn assert_tree(entries: &BTreeMap<u128, Vec<u8>>, recorded: bool, case: &str) {
    let mut parents = BTreeMap::from([(ROOT, ROOT)]);
    let mut left = vec![ROOT];

    while let Some(dir) = left.pop() {
        for (name, akey) in children(&entries[&dir]) {
            let entry = entries.get(&akey);
            let entry = entry.unwrap_or_else(|| panic!("{case}: '{name}' leads to nothing"));

            assert_eq!(parents.insert(akey, dir), None, "{case}: '{name}' is held twice");
            if !is_file(entry) {
                left.push(akey);
            }
        }
    }

    assert_eq!(
        parents.len(),
        entries.len(),
        "{case}: an a-node is held by no directory"
    );

    for (akey, holder) in parents {
        assert_eq!(
            parent(&entries[&akey]),
            recorded.then_some(holder),
            "{case}: the parent of {akey:x}"
        );
    }
}
