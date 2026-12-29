//! Indexes in the form that ArborDb 1.0 gave them, which a test makes of those that this release writes.

use std::path::Path;

use redb::{Database, ReadableTable, Table, TableDefinition};

/// The shared index table, as the raw engine sees it: the id of an index starts the key of each of its rows.
const INDEX: TableDefinition<&[u8], &[u8]> = TableDefinition::new("$index");

/// The reserved metadata table, as the raw engine sees it.
const METADATA: TableDefinition<&str, &[u8]> = TableDefinition::new("$metadata");

/// The record of [`METADATA`] that registers the indexes.
const REGISTRY: &str = "index_registry";

/// The record of [`METADATA`] that lists the features that the file requires.
const REQUIREMENTS: &str = "requirements";

/// The feature that an index whose rows hold names has its database require.
const ENTRY_NAMES: &[u8] = b"index-entry-names";

/// The length of the key of an entity.
const ENTITY_LEN: usize = 16;

/// Has the rows of each index of the database file at `path` hold no name, as ArborDb 1.0 wrote them,
/// and the file no longer require the feature that names call for.
///
/// The indexes are those of the table `t`, of which none was dropped:
/// `unique` tells whether each of them is, in the order of their registration.
pub fn forget_names(path: &Path, unique: &[bool]) {
    let db = Database::open(path).unwrap();
    let txn = db.begin_write().unwrap();

    {
        let mut meta = txn.open_table(METADATA).unwrap();
        forget_flags(&mut meta, unique.len() as u32);
        forget_requirement(&mut meta);

        let mut index = txn.open_table(INDEX).unwrap();
        let rows = index
            .iter()
            .unwrap()
            .map(|row| {
                let (key, value) = row.unwrap();

                (key.value().to_vec(), value.value().to_vec())
            })
            .collect::<Vec<_>>();

        for (key, value) in rows {
            // The names follow the entity in a unique index, and are all that the value holds in any other.
            let id = u32::from_be_bytes(key[..4].try_into().unwrap());
            let entity = if unique[id as usize] { &value[..ENTITY_LEN] } else { &[] };

            index.insert(key.as_slice(), entity).unwrap();
        }
    }

    txn.commit().unwrap();
}

/// Has the registry tell that the rows of its first indexes, as many as `count`, hold no name:
/// a bit of the id of each, which follows the name of its table.
fn forget_flags(meta: &mut Table<'_, &'static str, &'static [u8]>, count: u32) {
    let mut registry = meta.get(REGISTRY).unwrap().unwrap().value().to_vec();

    for id in 0..count {
        let record = |id: u32| [&1_u32.to_be_bytes(), b"t".as_slice(), &id.to_be_bytes()].concat();
        let flagged = record(id | 1 << 31);

        let at = registry
            .windows(flagged.len())
            .position(|bytes| bytes == flagged)
            .expect("the rows of the index hold names");
        registry[at..at + flagged.len()].copy_from_slice(&record(id));
    }

    meta.insert(REGISTRY, registry.as_slice()).unwrap();
}

/// Takes [`ENTRY_NAMES`] out of the features that the file requires, and the record of them where it was the only one:
/// a count, then each of them after its length.
fn forget_requirement(meta: &mut Table<'_, &'static str, &'static [u8]>) {
    let record = meta.get(REQUIREMENTS).unwrap().unwrap().value().to_vec();

    let mut kept = Vec::new();
    let mut left = &record[4..];
    while let Some((len, rest)) = left.split_first_chunk::<4>() {
        let (feature, rest) = rest.split_at(u32::from_be_bytes(*len) as usize);
        if feature != ENTRY_NAMES {
            kept.push([len, feature].concat());
        }

        left = rest;
    }

    if kept.is_empty() {
        meta.remove(REQUIREMENTS).unwrap();
    } else {
        let record = [(kept.len() as u32).to_be_bytes().as_slice(), &kept.concat()].concat();
        meta.insert(REQUIREMENTS, record.as_slice()).unwrap();
    }
}
