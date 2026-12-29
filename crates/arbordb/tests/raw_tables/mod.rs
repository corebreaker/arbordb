//! What a database file holds, as the raw engine sees it, for the tests that compare two states of one,
//! or alter one, through redb alone.

#![allow(dead_code)] // Each test file takes what it needs of them.

use std::{collections::BTreeMap, path::Path};

use redb::{Database, Key, ReadTransaction, ReadableDatabase, ReadableTable, TableDefinition, TableHandle};

/// The rows of one table of the engine: the bytes of each key, and those that stand there.
pub type Rows = BTreeMap<Vec<u8>, Vec<u8>>;

/// The table that holds the metadata of a database.
const METADATA: TableDefinition<&str, &[u8]> = TableDefinition::new("$metadata");

/// The key of the metadata where a database records the names of its tables.
pub const NAMES: &str = "table_names";

/// The key of the metadata where a protected database holds the signature of the names of its tables.
pub const NAMES_SIGNATURE: &str = "table_names_sig";

/// The rows of each table that the engine holds in the file at `path`, by the name that the engine gives it.
pub fn contents(path: &Path) -> BTreeMap<String, Rows> {
    let db = Database::open(path).unwrap();
    let txn = db.begin_read().unwrap();

    let names: Vec<String> = txn
        .list_tables()
        .unwrap()
        .map(|table| table.name().to_string())
        .collect();

    names
        .into_iter()
        .map(|name| {
            let rows = match name.as_str() {
                "$metadata" => rows::<&str>(&txn, &name, |key| key.as_bytes().to_vec()),
                "$index" | "$inodes" => rows::<&[u8]>(&txn, &name, |key| key.to_vec()),
                _ => rows::<u128>(&txn, &name, |key| key.to_be_bytes().to_vec()),
            };

            (name, rows)
        })
        .collect()
}

/// The rows of the table `name` of the engine, each key of which `bytes` turns into its bytes.
fn rows<K: Key + 'static>(
    txn: &ReadTransaction,
    name: &str,
    bytes: impl for<'k> Fn(K::SelfType<'k>) -> Vec<u8>,
) -> Rows {
    let table = txn.open_table(TableDefinition::<K, &[u8]>::new(name)).unwrap();

    table
        .iter()
        .unwrap()
        .map(|row| row.unwrap())
        .map(|(key, value)| (bytes(key.value()), value.value().to_vec()))
        .collect()
}

/// What the metadata of the file at `path` holds at `key`.
pub fn metadata(path: &Path, key: &str) -> Option<Vec<u8>> {
    contents(path)["$metadata"].get(key.as_bytes()).cloned()
}

/// Has the metadata of the file at `path` hold `value` at `key`, or nothing where it is `None`,
/// as a program that bypasses ArborDb to write the file would.
pub fn set_metadata(path: &Path, key: &str, value: Option<&[u8]>) {
    let db = Database::open(path).unwrap();
    let txn = db.begin_write().unwrap();

    {
        let mut metadata = txn.open_table(METADATA).unwrap();
        match value {
            Some(value) => drop(metadata.insert(key, value).unwrap()),
            None => drop(metadata.remove(key).unwrap()),
        }
    }

    txn.commit().unwrap();
}

/// The features that the database of the file at `path` requires of whoever opens it, in the order of their record.
pub fn required_features(path: &Path) -> Vec<String> {
    let Some(record) = metadata(path, "requirements") else {
        return Vec::new();
    };

    // A count, then the length and the text of each name.
    let mut names = Vec::new();
    let mut rest = &record[4..];
    while let Some((length, after)) = rest.split_first_chunk() {
        let (name, after) = after.split_at(u32::from_be_bytes(*length) as usize);

        names.push(String::from_utf8(name.to_vec()).unwrap());
        rest = after;
    }

    names
}

/// The record of the names of the tables, where `next` is the number of the next table created,
/// and `names` the identifier and the name of each table that goes by another one.
pub fn names_record(next: u64, names: &[(&str, &str)]) -> Vec<u8> {
    let mut record = next.to_be_bytes().to_vec();
    record.extend((names.len() as u32).to_be_bytes());

    for text in names.iter().flat_map(|&(id, name)| [id, name]) {
        record.extend((text.len() as u32).to_be_bytes());
        record.extend(text.as_bytes());
    }

    record
}
