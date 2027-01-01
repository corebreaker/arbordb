//! [`TableNames`]: what a database records of the names of its tables.

use std::collections::BTreeMap;

use redb::ReadableTable;

use super::functions::{check_name, is_table_id};
use crate::{
    codec::{self, Reader},
    constants::{is_reserved_table_name, META_TABLE_NAMES_KEY, TABLE_ID_PREFIX, TABLE_NAMES_FEATURE},
    engine::{require_feature, EngineResult},
    error::{AdbError, AdbResult},
    index::registry::MetaTable,
};

/// What a database records of the names of its tables: nothing before the first rename or deletion of one,
/// so that a database which sees neither holds, to the byte, what it would hold without them.
/// It then records the name of each table that goes by another one than its identifier,
/// and the number that the next table created takes for its own.
///
/// One record under one key of `$metadata` holds the whole: the number, a count,
/// then the identifier and the name of each of those tables, in the order of the identifiers.
#[derive(Default)]
pub(crate) struct TableNames {
    /// The number of the next table created, or `None` where the database records nothing.
    next:  Option<u64>,
    /// The name of each table that goes by another one than its identifier, by identifier.
    names: BTreeMap<String, String>,
}

/// What a database records of one name.
#[derive(Debug)]
pub(super) enum Recorded {
    /// The table of this identifier has the name.
    Table(String),
    /// The table that has the name for identifier goes by another one, and no table has this one.
    Left,
    /// Nothing: a table has the name where it has it for identifier.
    Nothing,
}

impl TableNames {
    /// What `meta`, the `$metadata` of a database, records.
    /// It fails with [`Corrupt`](AdbError::Corrupt) where the record holds what none was written with.
    pub(crate) fn load<M>(meta: &M) -> AdbResult<Self>
    where
        M: ReadableTable<&'static str, &'static [u8]>, {
        match meta.get(META_TABLE_NAMES_KEY).engine()? {
            Some(record) => Self::decode(record.value()),
            None => Ok(Self::default()),
        }
    }

    /// Decodes a record.
    fn decode(record: &[u8]) -> AdbResult<Self> {
        let (next, entries) = read(record)?;
        let names = entries
            .map(|entry| entry.map(|(id, name)| (id.to_string(), name.to_string())))
            .collect::<AdbResult<_>>()?;

        Ok(Self {
            next: Some(next),
            names,
        })
    }

    /// The record of these names, where `next` is the number of the next table created.
    fn encode(&self, next: u64) -> AdbResult<Vec<u8>> {
        let count = u32::try_from(self.names.len())
            // no-coverage:start — no database holds u32::MAX tables
            .map_err(|_| AdbError::Corrupt(String::from("the names of the tables exceed u32::MAX entries")))?;
        // no-coverage:stop

        let mut record = Vec::new();
        record.extend_from_slice(&next.to_be_bytes());
        codec::put_u32(&mut record, count);

        for (id, name) in &self.names {
            codec::put_bytes(&mut record, id.as_bytes());
            codec::put_bytes(&mut record, name.as_bytes());
        }

        Ok(record)
    }

    /// Records these names in `meta`, and that the database requires a release which follows them.
    /// It writes nothing where there is nothing to record.
    pub(super) fn store(&self, meta: &mut MetaTable<'_>) -> AdbResult<()> {
        let Some(next) = self.next else {
            return Ok(());
        };

        let record = self.encode(next)?;
        meta.insert(META_TABLE_NAMES_KEY, record.as_slice()).engine()?;

        require_feature(meta, TABLE_NAMES_FEATURE)
    }

    /// What `meta` records of `name`: it goes through the record in place, and decodes none of the other names.
    pub(super) fn find<M>(meta: &M, name: &str) -> AdbResult<Recorded>
    where
        M: ReadableTable<&'static str, &'static [u8]>, {
        let Some(record) = meta.get(META_TABLE_NAMES_KEY).engine()? else {
            return Ok(Recorded::Nothing);
        };

        let mut found = Recorded::Nothing;
        for entry in read(record.value())?.1 {
            let (id, named) = entry?;
            if named == name {
                return Ok(Recorded::Table(id.to_string()));
            }

            if id == name {
                found = Recorded::Left;
            }
        }

        Ok(found)
    }

    /// The name of the table whose identifier is `id`: its identifier itself, where nothing is recorded of it.
    pub(crate) fn name_of<'n>(&'n self, id: &'n str) -> &'n str {
        self.names.get(id).map_or(id, String::as_str)
    }

    /// The name of a table that the engine holds, whose identifier is `id`.
    /// It fails with [`Corrupt`](AdbError::Corrupt) where nothing is recorded of one that only a number identifies.
    pub(crate) fn name_of_held<'n>(&'n self, id: &'n str) -> AdbResult<&'n str> {
        let name = self.name_of(id);
        if is_reserved_table_name(name) {
            return Err(AdbError::Corrupt(format!("the table '{id}' has no name")));
        }

        Ok(name)
    }

    /// The identifier of the next table created in the database of `meta`, whose name is `name`:
    /// a numbered one, which no table ever had, or `name` itself where the database records nothing,
    /// since no table of that name was ever renamed or deleted. It decodes no name.
    pub(crate) fn next_id<M>(meta: &M, name: &str) -> AdbResult<String>
    where
        M: ReadableTable<&'static str, &'static [u8]>, {
        match meta.get(META_TABLE_NAMES_KEY).engine()? {
            Some(record) => Ok(format!("{TABLE_ID_PREFIX}{}", read(record.value())?.0)),
            None => Ok(name.to_string()),
        }
    }

    /// Adds the table created under the name `name`, whose identifier `id` is the [next one](Self::next_id),
    /// in a database that records the names of its tables.
    pub(super) fn create(&mut self, id: &str, name: &str) -> AdbResult<()> {
        // No database creates that many tables: the record holds another number than the one that was written.
        let Some(next) = self.next.unwrap_or_default().checked_add(1) else {
            return Err(AdbError::Corrupt(String::from("the next table has no number left")));
        };

        self.next = Some(next);
        self.names.insert(id.to_string(), name.to_string());

        Ok(())
    }

    /// Gives the table whose identifier is `id` the name `name`.
    /// The database records the names of its tables from then on.
    pub(crate) fn rename(&mut self, id: &str, name: &str) {
        self.next.get_or_insert_default();

        // A table that takes the name that it was created under goes by its identifier again.
        if id == name {
            self.names.remove(id);
        } else {
            self.names.insert(id.to_string(), name.to_string());
        }
    }

    /// Takes the table whose identifier is `id` out, once it is deleted.
    /// The database records the names of its tables from then on, so that no table takes this identifier again.
    pub(crate) fn delete(&mut self, id: &str) {
        self.next.get_or_insert_default();
        self.names.remove(id);
    }
}

/// What `record` holds: the number of the next table created, then the identifier and the name of each table that it
/// names, one after the other. It fails with [`Corrupt`](AdbError::Corrupt) at the first one that no table could have.
fn read(record: &[u8]) -> AdbResult<(u64, impl Iterator<Item = AdbResult<(&str, &str)>>)> {
    let mut r = Reader::new(record);
    let next = r.u64()?;
    // An entry takes at least the lengths of its identifier and of its name.
    let count = r.count(4 + 4)?;

    Ok((next, (0..count).map(move |_| read_entry(&mut r))))
}

/// Reads the identifier and the name of a table.
///
/// The one is never that of a table of the engine's own, which a call would then read, or delete, as one of the
/// application, nor empty, which the engine takes for a mistake of its caller. The other is one that a handle may open.
fn read_entry<'r>(r: &mut Reader<'r>) -> AdbResult<(&'r str, &'r str)> {
    let mut text = || {
        std::str::from_utf8(r.bytes()?)
            .map_err(|_| AdbError::Corrupt(String::from("invalid utf-8 in the names of the tables")))
    };

    let (id, name) = (text()?, text()?);
    if !is_table_id(id) || check_name(name).is_err() {
        return Err(AdbError::Corrupt(format!(
            "the names of the tables give '{id}' the name '{name}'"
        )));
    }

    Ok((id, name))
}

#[cfg(test)]
mod tests {
    use std::assert_matches;

    use redb::{backends::InMemoryBackend, Database};

    use super::*;
    use crate::{
        codec::flipped,
        engine::{required_features, META_TABLE},
    };

    /// The record of a number and of entries, whatever they are.
    fn record(next: u64, entries: &[(&str, &str)]) -> Vec<u8> {
        let names = entries
            .iter()
            .map(|&(id, name)| (id.to_string(), name.to_string()))
            .collect();

        let names = TableNames {
            next: Some(next),
            names,
        };

        names.encode(next).unwrap()
    }

    #[test]
    fn a_database_records_the_names_of_its_tables_once_one_is_renamed_or_deleted() {
        let mut names = TableNames::default();
        assert_eq!((names.next, names.name_of("users")), (None, "users"));

        names.rename("users", "people");
        assert_eq!((names.next, names.name_of("users")), (Some(0), "people"));

        // A new table may have the name that another one left.
        names.create("$table-0", "users").unwrap();
        assert_eq!((names.next, names.name_of("$table-0")), (Some(1), "users"));

        // A table that takes back the name it was created under goes by its identifier.
        names.rename("$table-0", "members");
        names.rename("users", "users");
        assert_eq!(names.name_of("users"), "users");
        assert_eq!(names.names.len(), 1);

        // The identifier of a table deleted is never given again.
        names.delete("$table-0");
        assert_eq!(names.next, Some(1));
        assert!(names.names.is_empty());

        let mut names = TableNames::default();
        names.delete("users");
        assert_eq!(names.next, Some(0));
    }

    #[test]
    fn the_record_tells_which_table_has_a_name() {
        let db = Database::builder().create_with_backend(InMemoryBackend::new()).unwrap();
        let txn = db.begin_write().unwrap();
        let mut meta = txn.open_table(META_TABLE).unwrap();

        // Nothing is recorded, nor required, before the first rename.
        TableNames::default().store(&mut meta).unwrap();
        assert!(meta.get(META_TABLE_NAMES_KEY).unwrap().is_none());
        assert!(required_features(&meta).unwrap().is_empty());
        assert_matches!(TableNames::find(&meta, "users"), Ok(Recorded::Nothing));
        assert_eq!(TableNames::next_id(&meta, "users").unwrap(), "users");

        let mut names = TableNames::default();
        names.rename("users", "people");
        names.create("$table-0", "orders").unwrap();
        names.store(&mut meta).unwrap();

        assert_eq!(required_features(&meta).unwrap(), [TABLE_NAMES_FEATURE]);
        assert_matches!(TableNames::find(&meta, "people"), Ok(Recorded::Table(id)) if id == "users");
        assert_matches!(TableNames::find(&meta, "orders"), Ok(Recorded::Table(id)) if id == "$table-0");
        assert_matches!(TableNames::find(&meta, "users"), Ok(Recorded::Left));
        assert_matches!(TableNames::find(&meta, "notes"), Ok(Recorded::Nothing));
        assert_eq!(TableNames::next_id(&meta, "notes").unwrap(), "$table-1");

        // A table may have the name that another one has for identifier.
        let mut names = TableNames::load(&meta).unwrap();
        names.rename("$table-0", "users");
        names.store(&mut meta).unwrap();
        assert_matches!(TableNames::find(&meta, "users"), Ok(Recorded::Table(id)) if id == "$table-0");

        let names = TableNames::load(&meta).unwrap();
        assert_eq!(names.next, Some(1));
        assert_eq!(names.name_of("users"), "people");
    }

    #[test]
    fn a_read_of_the_names_ends_whichever_bit_of_them_flips() {
        for record in flipped(&record(
            1,
            &[("$table-0", "users"), ("note", "memo"), ("users", "people")],
        )) {
            assert_matches!(
                TableNames::decode(&record).map(drop),
                Ok(()) | Err(AdbError::Corrupt(_))
            );
        }
    }

    #[test]
    fn a_record_that_names_what_no_table_could_be_is_corrupt() {
        assert!(TableNames::decode(&record(1, &[("users", "people")])).is_ok());

        for (id, name) in [
            // A table of the engine, or one of no name, which it would panic on.
            ("$metadata", "people"),
            ("$inodes", "people"),
            ("", "people"),
            // A name that no handle may open.
            ("users", ""),
            ("users", "$table-0"),
        ] {
            assert_matches!(
                TableNames::decode(&record(1, &[(id, name)])).map(drop),
                Err(AdbError::Corrupt(_)),
                "{id:?}, {name:?}"
            );
        }

        // The number of a table is never given twice, even where the record holds the last one.
        let mut names = TableNames::decode(&record(u64::MAX, &[])).unwrap();
        assert_matches!(names.create("$table-0", "users"), Err(AdbError::Corrupt(_)));
    }
}
