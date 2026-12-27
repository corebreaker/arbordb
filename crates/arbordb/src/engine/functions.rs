//! The storage-engine boundary: redb table definitions, metadata bootstrap, and
//! the read-side directory-tree walk. The concrete engine (redb) is confined to
//! this layer.

use super::{
    database::EngineDb,
    entry::{get_entry_kind, entry_split, EntryKind},
    features,
};

use crate::{
    codec::ArchivedDir,
    constants::{FORMAT_VERSION, INDEX_TABLE_NAME, META_FORMAT_VERSION_KEY, METADATA_TABLE_NAME},
    error::{AdbError, AdbResult},
    AKey,
};

use redb::{Key, ReadOnlyTable, ReadTransaction, ReadableTable, TableDefinition, TableError, Value};

/// The value type of a data table: an a-node's entry blob. redb hands back a slice
/// borrowing the page, which is exactly the zero-copy read path.
pub(crate) type EntryBytes = &'static [u8];

/// The reserved metadata table: small keyed blobs — the format version and the
/// secondary-index registry. Byte-valued so it can hold either.
pub(crate) const META_TABLE: TableDefinition<&str, EntryBytes> = TableDefinition::new(METADATA_TABLE_NAME);

/// The per-table data table: `AKey` (as `u128`) → entry blob (a directory or a file).
pub(crate) fn data_def(name: &str) -> TableDefinition<'_, u128, EntryBytes> {
    TableDefinition::new(name)
}

/// The shared secondary-index table: an order-preserving byte key
/// (`index-id · encoded-columns · entity`) → an entity key (unique) or nothing,
/// then the names that lead to the entity (see the `row` module of the indexes).
pub(crate) const INDEX_TABLE: TableDefinition<&[u8], &[u8]> = TableDefinition::new(INDEX_TABLE_NAME);

/// Opens the table `def` as the snapshot `txn` holds it, or returns `None` where it holds none of that name:
/// a table exists once a write transaction that opened it has committed.
/// It fails where the table of that name holds other types than `def` tells, as one that ArborDb did not write may.
pub(crate) fn open_existing<K, V>(
    txn: &ReadTransaction,
    def: TableDefinition<'_, K, V>,
) -> AdbResult<Option<ReadOnlyTable<K, V>>>
where
    K: Key + 'static,
    V: Value + 'static, {
    match txn.open_table(def) {
        Ok(table) => Ok(Some(table)),
        Err(TableError::TableDoesNotExist(_)) => Ok(None),
        Err(error) => Err(error.into()),
    }
}

/// Checks the format version that the database records, and the features it requires,
/// and records the format version on a fresh database.
///
/// It reads them in a read transaction, and begins a write transaction only on a fresh database, which records none:
/// the open of an existing database writes nothing, so that it needs no right to write the file,
/// and a handle that the open makes a guest, which is read-only, begins no write transaction.
/// A database opened read-only refuses the write transaction, so that a fresh one fails to open.
pub(crate) fn bootstrap_metadata(db: &EngineDb) -> AdbResult<()> {
    {
        let txn = db.begin_read()?;
        let meta = open_existing(&txn, META_TABLE)?;

        // An existing database records its format version. Past it, reject a file that requires an optional feature
        // this build lacks — e.g. a protected (`permissions`) file opened by a binary compiled without it.
        // Gracefully-degrading features are never recorded, so this never rejects them.
        if let Some(meta) = &meta
            && format_version_recorded(meta)?
        {
            return features::check(meta);
        }
    }

    // A fresh database records the format version that this build writes.
    let txn = db.begin_write()?;
    {
        let mut meta = txn.open_table(META_TABLE)?;
        meta.insert(META_FORMAT_VERSION_KEY, FORMAT_VERSION.to_be_bytes().as_slice())?;

        features::check(&meta)?;
    }
    txn.commit()?;

    Ok(())
}

/// Checks the format version that `meta` records against the one this build writes,
/// and returns whether it records one, which a fresh database does not.
fn format_version_recorded<R>(meta: &R) -> AdbResult<bool>
where
    R: ReadableTable<&'static str, EntryBytes>, {
    let Some(guard) = meta.get(META_FORMAT_VERSION_KEY)? else {
        return Ok(false);
    };

    let bytes: [u8; 8] = guard
        .value()
        .try_into()
        // no-coverage:start — only a corrupted record holds a version of the wrong length
        .map_err(|_| AdbError::Corrupt("invalid on-disk format version".into()))?;
    // no-coverage:stop

    let version = u64::from_be_bytes(bytes);
    if version > FORMAT_VERSION {
        // no-coverage:start — only a file written by a newer build reaches this
        return Err(AdbError::SchemaMismatch(format!(
            "on-disk format version {version} is newer than this build's {FORMAT_VERSION}"
        )));
        // no-coverage:stop
    }

    Ok(true)
}

/// Reads an a-node's raw entry blob (an owned copy), or `None` if absent.
pub(crate) fn read_entry<R>(table: &R, akey: AKey) -> AdbResult<Option<Vec<u8>>>
where
    R: ReadableTable<u128, EntryBytes>, {
    Ok(table.get(u128::from(akey))?.map(|guard| guard.value().to_vec()))
}

/// The filesystem kind of a-node `akey`, or `None` if absent.
pub(crate) fn fetch_entry_kind<R>(table: &R, akey: AKey) -> AdbResult<Option<EntryKind>>
where
    R: ReadableTable<u128, EntryBytes>, {
    // Read the kind tag straight from the borrowed page — never copy a whole
    // (possibly large) entry into an owned buffer just to read its leading byte.
    match table.get(u128::from(akey))? {
        Some(guard) => Ok(Some(get_entry_kind(guard.value())?)),
        None => Ok(None),
    }
}

/// The child key under directory `parent` named `name`, or `None` if `parent` is
/// absent, is not a directory, or has no such child.
pub(crate) fn child_of<R>(table: &R, parent: AKey, name: &str) -> AdbResult<Option<AKey>>
where
    R: ReadableTable<u128, EntryBytes>, {
    // Navigate the directory blob in place: read it borrowed, extract the one child
    // key, drop the guard — never copy a whole directory to read a single entry.
    let Some(guard) = table.get(u128::from(parent))? else {
        return Ok(None);
    };

    let (kind, payload) = entry_split(guard.value())?;
    if kind != EntryKind::Dir {
        return Ok(None);
    }

    ArchivedDir::new(payload)?.get(name)
}

#[cfg(test)]
mod tests {
    use super::*;

    use redb::{backends::InMemoryBackend, Database, ReadOnlyDatabase, ReadableDatabase};
    use std::assert_matches;

    /// The format version that `db` records.
    fn recorded_version(db: &EngineDb) -> Option<u64> {
        let txn = db.begin_read().unwrap();
        let meta = txn.open_table(META_TABLE).unwrap();
        let version = meta.get(META_FORMAT_VERSION_KEY).unwrap();

        version.map(|guard| u64::from_be_bytes(guard.value().try_into().unwrap()))
    }

    #[test]
    fn a_table_that_is_missing_opens_as_none_and_one_of_other_types_fails() {
        let db = Database::builder().create_with_backend(InMemoryBackend::new()).unwrap();
        let txn = db.begin_write().unwrap();
        txn.open_table(TableDefinition::<&str, u64>::new("t")).unwrap();
        txn.commit().unwrap();

        let snapshot = db.begin_read().unwrap();
        assert!(open_existing(&snapshot, data_def("other")).unwrap().is_none());

        // Read as a missing one, this table would pass for an empty one.
        assert_matches!(
            open_existing(&snapshot, data_def("t")).map(drop),
            Err(AdbError::Engine(_))
        );
    }

    #[test]
    fn the_bootstrap_of_an_existing_database_writes_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("db.redb");

        // The bootstrap of a fresh database records the format version.
        {
            let db = EngineDb::create(&path).unwrap();
            bootstrap_metadata(&db).unwrap();
        }

        // Opened read-only, the database refuses every write transaction: the bootstrap only reads it.
        let db = EngineDb::ReadOnly(ReadOnlyDatabase::open(&path).unwrap());
        bootstrap_metadata(&db).unwrap();

        assert_eq!(recorded_version(&db), Some(FORMAT_VERSION));
    }

    #[test]
    fn a_fresh_database_opened_read_only_fails_its_bootstrap() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("db.redb");
        drop(Database::create(&path).unwrap());

        // The file holds no metadata table: recording the format version would write it.
        let db = EngineDb::ReadOnly(ReadOnlyDatabase::open(&path).unwrap());
        let refused = bootstrap_metadata(&db);

        assert_matches!(refused, Err(AdbError::PermissionDenied(_)));
    }

    #[test]
    fn a_metadata_table_without_a_format_version_records_one() {
        let db = Database::builder().create_with_backend(InMemoryBackend::new()).unwrap();
        let txn = db.begin_write().unwrap();
        txn.open_table(META_TABLE).unwrap();
        txn.commit().unwrap();

        // The table exists, but records no format version: the database is a fresh one.
        let db = EngineDb::Writable {
            db,
            file: None,
        };
        bootstrap_metadata(&db).unwrap();

        assert_eq!(recorded_version(&db), Some(FORMAT_VERSION));
    }
}
