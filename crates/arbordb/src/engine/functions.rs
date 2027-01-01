//! The storage-engine boundary: redb table definitions, metadata bootstrap, and
//! the read-side directory-tree walk. The concrete engine (redb) is confined to
//! this layer.

use redb::{Key, ReadOnlyTable, ReadTransaction, ReadableTable, TableDefinition, TableError, Value};

use super::{
    database::EngineDb,
    entry::{get_entry_kind, entry_split, EntryKind},
    errors::{EngineError, EngineResult},
    features,
    format::{self, Format},
    platform,
};

use crate::{
    codec::ArchivedDir,
    constants::{INDEX_TABLE_NAME, META_FORMAT_VERSION_KEY, METADATA_TABLE_NAME},
    error::{AdbError, AdbResult},
    AKey,
};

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
        Err(error) => Err(error.into_adb()),
    }
}

/// The format of the database, which it keeps for life: the one whose version it records,
/// once the platform that created it and the features that it requires are checked,
/// or that of a new database, which a fresh one records.
///
/// It reads them in a read transaction, and begins a write transaction only on a fresh database, which records none:
/// the open of an existing database writes nothing, so that it needs no right to write the file,
/// and a handle that the open makes a guest, which is read-only, begins no write transaction.
/// A database opened read-only refuses the write transaction, so that a fresh one fails to open.
pub(crate) fn bootstrap_metadata(db: &EngineDb) -> AdbResult<&'static dyn Format> {
    {
        let txn = db.begin_read().engine()?;
        let meta = open_existing(&txn, META_TABLE)?;

        // An existing database records its format version. Past it, reject a file that a wider platform created,
        // which no build opens on this one, then a file that requires an optional feature this build lacks —
        // e.g. a protected (`permissions`) file opened by a binary compiled without it.
        // Gracefully-degrading features are never recorded, so this never rejects them.
        if let Some(meta) = &meta
            && let Some(format) = recorded_format(meta)?
        {
            platform::check(meta, usize::BITS)?;
            features::check(meta)?;

            return Ok(format);
        }
    }

    let format = format::of_version(format::NEW_DATABASE)?;

    let txn = db.begin_write()?;
    {
        let mut meta = txn.open_table(META_TABLE).engine()?;
        meta.insert(META_FORMAT_VERSION_KEY, format::NEW_DATABASE.to_be_bytes().as_slice())
            .engine()?;
        format.record_platform(&mut meta)?;

        features::check(&meta)?;
    }
    txn.commit().engine()?;

    Ok(format)
}

/// The format whose version `meta` records, or `None` where it records none, as a fresh database.
/// It fails for a version that this build does not know.
fn recorded_format<R>(meta: &R) -> AdbResult<Option<&'static dyn Format>>
where
    R: ReadableTable<&'static str, EntryBytes>, {
    let Some(guard) = meta.get(META_FORMAT_VERSION_KEY).engine()? else {
        return Ok(None);
    };

    let version: [u8; 8] = guard
        .value()
        .try_into()
        .map_err(|_| AdbError::Corrupt("invalid on-disk format version".into()))?;

    format::of_version(u64::from_be_bytes(version)).map(Some)
}

/// Reads an a-node's raw entry blob (an owned copy), or `None` if absent.
pub(crate) fn read_entry<R>(table: &R, akey: AKey) -> AdbResult<Option<Vec<u8>>>
where
    R: ReadableTable<u128, EntryBytes>, {
    Ok(table
        .get(u128::from(akey))
        .engine()?
        .map(|guard| guard.value().to_vec()))
}

/// Hands `read` the entry of a-node `akey`, borrowed in place, out of the engine's page. `None` if the a-node is
/// absent.
pub(crate) fn with_entry<R, T>(
    table: &R,
    akey: AKey,
    read: impl FnOnce(&[u8]) -> AdbResult<T>,
) -> AdbResult<Option<T>>
where
    R: ReadableTable<u128, EntryBytes>, {
    match table.get(u128::from(akey)).engine()? {
        Some(guard) => read(guard.value()).map(Some),
        None => Ok(None),
    }
}

/// The filesystem kind of a-node `akey`, or `None` if absent.
pub(crate) fn fetch_entry_kind<R>(table: &R, akey: AKey) -> AdbResult<Option<EntryKind>>
where
    R: ReadableTable<u128, EntryBytes>, {
    // Read the kind tag straight from the borrowed page — never copy a whole
    // (possibly large) entry into an owned buffer just to read its leading byte.
    match table.get(u128::from(akey)).engine()? {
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
    let Some(guard) = table.get(u128::from(parent)).engine()? else {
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
    use std::assert_matches;

    use redb::{backends::InMemoryBackend, Database, ReadOnlyDatabase, ReadableDatabase};

    use super::*;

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

        assert_eq!(recorded_version(&db), Some(format::NEW_DATABASE));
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

    /// A database whose `$metadata` records `version` as its format version, as these bytes.
    fn recording(version: &[u8]) -> EngineDb {
        let db = Database::builder().create_with_backend(InMemoryBackend::new()).unwrap();
        let txn = db.begin_write().unwrap();
        txn.open_table(META_TABLE)
            .unwrap()
            .insert(META_FORMAT_VERSION_KEY, version)
            .unwrap();
        txn.commit().unwrap();

        EngineDb::Writable {
            db,
            file: None,
        }
    }

    #[test]
    fn a_database_keeps_the_format_whose_version_it_records() {
        let parent = AKey::generate();

        for (version, recorded_parent) in [(1u64, None), (2, Some(parent))] {
            let db = recording(&version.to_be_bytes());
            let format = bootstrap_metadata(&db).unwrap();

            assert_eq!(format.recorded_parent(parent), recorded_parent);
            assert_eq!(recorded_version(&db), Some(version));
        }
    }

    #[test]
    fn a_format_version_that_this_build_does_not_know_is_refused() {
        let newer = bootstrap_metadata(&recording(&3u64.to_be_bytes()));
        assert_matches!(newer, Err(AdbError::SchemaMismatch(why)) if why.contains("format version 3"));

        for corrupted in [&[][..], &[0; 8], &[2], &[0, 0, 0, 0, 0, 0, 0, 0, 2]] {
            let refused = bootstrap_metadata(&recording(corrupted));

            assert_matches!(refused, Err(AdbError::Corrupt(_)), "{corrupted:?}");
        }
    }

    #[test]
    fn a_database_that_a_wider_platform_created_is_refused_as_such_whatever_it_requires() {
        let db = recording(&2u64.to_be_bytes());
        let txn = db.begin_write().unwrap();
        {
            let mut meta = txn.open_table(META_TABLE).unwrap();
            platform::record(&mut meta, 2 * usize::BITS).unwrap();
            features::require(&mut meta, "a-later-feature").unwrap();
        }
        txn.commit().unwrap();

        // An unknown format version fails with the same variant: the text tells the two refusals apart.
        let refused = bootstrap_metadata(&db);
        assert_matches!(refused, Err(AdbError::SchemaMismatch(why)) if why.contains("created on a platform of"));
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

        assert_eq!(recorded_version(&db), Some(format::NEW_DATABASE));
    }
}
