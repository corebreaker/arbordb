//! [`RegistryRepository`] — the whole secondary-index registry as one blob under
//! `META_INDEX_REGISTRY_KEY`: a monotonic id allocator plus the table-scoped
//! entries. Every mutation is a read-modify-write of that single value; ids are
//! allocated once and never reused, so a leftover physical entry can never collide
//! with a future index.

use redb::{ReadableTable, Table};

use super::{super::IndexId, IndexEntry};
use crate::{
    codec::{self, Reader},
    constants::META_INDEX_REGISTRY_KEY,
    engine::EngineResult,
    error::{AdbError, AdbResult},
    index::{definitions::IndexDef, requirement},
    tables::TableNames,
};

/// The write handle to the metadata table.
pub(crate) type MetaTable<'txn> = Table<'txn, &'static str, &'static [u8]>;

/// The bit that a record adds to the id of its index where each row of the index holds the names that lead to its
/// entity ([`IndexEntry::holds_names`]). No id takes it: the registry hands out those below it alone.
const HOLDS_NAMES: u32 = 1 << 31;

/// The whole registry: an id allocator plus every registered entry.
#[derive(Default)]
pub(super) struct RegistryRepository {
    /// The next index id to hand out (monotonic; ids are never reused).
    next_id: u32,
    /// Every registered index entry, across all tables.
    entries: Vec<IndexEntry>,
}

impl RegistryRepository {
    /// Decodes the registry blob: the `next_id` allocator, an entry count, then each
    /// `(table, id, def)` record.
    fn decode(data: &[u8]) -> AdbResult<Self> {
        let mut r = Reader::new(data);
        let next_id = r.u32()?;
        // A record takes at least the length of its table's name, its id, and its definition.
        let count = r.count(4 + 4 + IndexDef::LEAST_LEN)?;

        let mut entries = Vec::with_capacity(count);
        for _ in 0..count {
            let table = std::str::from_utf8(r.bytes()?)
                .map(str::to_string)
                .map_err(|_| AdbError::Corrupt("invalid utf-8 in index registry".into()))?;

            let id = r.u32()?;
            let def = IndexDef::decode(&mut r)?;
            let holds_names = id & HOLDS_NAMES != 0;
            entries.push(IndexEntry::new(table, IndexId(id & !HOLDS_NAMES), def, holds_names));
        }

        Ok(Self {
            next_id,
            entries,
        })
    }

    /// Loads the registry, or an empty one when the metadata key is absent.
    fn load<T: ReadableTable<&'static str, &'static [u8]>>(meta: &T) -> AdbResult<Self> {
        match meta.get(META_INDEX_REGISTRY_KEY).engine()? {
            Some(guard) => Self::decode(guard.value()),
            None => Ok(Self::default()),
        }
    }

    /// Encodes the registry, including its entry count, as a `u32`.
    ///
    /// This caps the registry at `u32::MAX` index entries (across the whole
    /// database, not per table) — far beyond any realistic schema — and is
    /// reported as [`AdbError::Corrupt`] rather than silently truncated.
    fn encode(&self) -> AdbResult<Vec<u8>> {
        let count = u32::try_from(self.entries.len())
            // no-coverage:start — no registry holds u32::MAX indexes
            .map_err(|_| AdbError::Corrupt("index registry exceeds u32::MAX entries".into()))?;
        // no-coverage:stop

        let mut buf = Vec::new();
        codec::put_u32(&mut buf, self.next_id);
        codec::put_u32(&mut buf, count);

        for entry in &self.entries {
            let holds_names = if entry.holds_names() { HOLDS_NAMES } else { 0 };

            codec::put_bytes(&mut buf, entry.table().as_bytes());
            codec::put_u32(&mut buf, entry.id().0 | holds_names);
            entry.def().encode(&mut buf);
        }

        Ok(buf)
    }

    /// Persists the registry back to its single metadata value.
    fn store(&self, meta: &mut MetaTable<'_>) -> AdbResult<()> {
        let record = self.encode()?;
        meta.insert(META_INDEX_REGISTRY_KEY, record.as_slice()).engine()?;

        Ok(())
    }

    /// Looks up an index by `table` and `name`.
    pub(crate) fn lookup<T: ReadableTable<&'static str, &'static [u8]>>(
        meta: &T,
        table: &str,
        name: &str,
    ) -> AdbResult<Option<IndexEntry>> {
        let registry = Self::load(meta)?;
        let entry = registry
            .entries
            .into_iter()
            .find(|e| e.table() == table && e.def().name() == name);

        Ok(entry)
    }

    /// Returns every index registered on `table`, in registration order.
    pub(crate) fn for_table<T: ReadableTable<&'static str, &'static [u8]>>(
        meta: &T,
        table: &str,
    ) -> AdbResult<Vec<IndexEntry>> {
        let registry = Self::load(meta)?;
        let entries = registry.entries.into_iter().filter(|e| e.table() == table).collect();

        Ok(entries)
    }

    /// Reports whether an index named `name` is registered on `table`, decoding
    /// only each record's table and index name — never a full [`IndexDef`]. It
    /// walks the registry blob in place (skipping every record's columns and
    /// pattern via [`IndexDef::decode_name`]) and stops at the first match, so it
    /// allocates nothing and parses no column paths.
    pub(crate) fn has<T: ReadableTable<&'static str, &'static [u8]>>(
        meta: &T,
        table: &str,
        name: &str,
    ) -> AdbResult<bool> {
        let Some(guard) = meta.get(META_INDEX_REGISTRY_KEY).engine()? else {
            return Ok(false);
        };

        let mut r = Reader::new(guard.value());
        let _next_id = r.u32()?;
        let count = r.u32()?;

        for _ in 0..count {
            let same_table = std::str::from_utf8(r.bytes()?)
                .map_err(|_| AdbError::Corrupt("invalid utf-8 in index registry".into()))?
                == table;

            let _id = r.u32()?;
            let entry_name = IndexDef::decode_name(&mut r)?;

            if same_table && entry_name == name {
                return Ok(true);
            }
        }

        Ok(false)
    }

    /// Whether the registry holds any index at all, across every table — reading
    /// only the entry count, never a record. Used at open to prime the write path's
    /// "has any index" fast-path flag, so an index-free database skips the registry
    /// read on every mutation.
    pub(crate) fn any<T: ReadableTable<&'static str, &'static [u8]>>(meta: &T) -> AdbResult<bool> {
        let Some(guard) = meta.get(META_INDEX_REGISTRY_KEY).engine()? else {
            return Ok(false);
        };

        let mut r = Reader::new(guard.value());
        let _next_id = r.u32()?;

        Ok(r.u32()? > 0)
    }

    /// Removes the index named `name` on `table`, returning the entry that was
    /// removed (so its physical entries can be purged) or `None` when no such index
    /// exists. The `next_id` allocator is deliberately left untouched — ids are
    /// never reused, so a stale physical entry can never collide with a future index.
    pub(super) fn delete(meta: &mut MetaTable<'_>, table: &str, name: &str) -> AdbResult<Option<IndexEntry>> {
        let mut registry = Self::load(meta)?;

        let pos = registry
            .entries
            .iter()
            .position(|e| e.table() == table && e.def().name() == name);

        let Some(pos) = pos else {
            return Ok(None);
        };

        let entry = registry.entries.remove(pos);
        registry.store(meta)?;

        Ok(Some(entry))
    }

    /// Records that each row of the index named `name` on `table` holds the names that lead to its entity from now on,
    /// and that the database requires a release which maintains them.
    /// The caller writes each row of the index anew in the same transaction.
    pub(super) fn hold_names(meta: &mut MetaTable<'_>, table: &str, name: &str) -> AdbResult<()> {
        let mut registry = Self::load(meta)?;

        for entry in &mut registry.entries {
            if entry.table() == table && entry.def().name() == name {
                entry.hold_names();
            }
        }

        registry.store(meta)?;
        requirement::require_entry_names(meta)
    }

    /// Registers `def`, returning whether a new index was created
    /// (`false` when an identical one already existed — idempotent).
    /// It refuses, first of all, a definition that no table may register ([`IndexDef::validate`]).
    /// It records the requirements that keep ArborDb 1.0.0 from the database (see [`requirement`]):
    /// a unique index whose `Null`s are not distinct, which that release would rewrite as one whose `Null`s are,
    /// a column with aliases, which it could not decode, and the names that each row of the new index holds,
    /// which it would not maintain. An index that exists already keeps the form of its rows.
    pub(super) fn create(meta: &mut MetaTable<'_>, table: &str, def: &IndexDef) -> AdbResult<bool> {
        def.validate()?;

        let mut registry = Self::load(meta)?;
        let entry = registry
            .entries
            .iter()
            .find(|e| e.table() == table && e.def().name() == def.name());

        if let Some(entry) = entry {
            if entry.def() == def {
                return Ok(false);
            }

            return Err(AdbError::SchemaMismatch(format!(
                "index '{name}' on table '{table}' already exists with a different definition",
                name = def.name(),
                table = TableNames::load(&*meta)?.name_of(table)
            )));
        }

        // No registry hands out that many ids: it holds other bytes than those that were written.
        let id = registry.next_id;
        if id >= HOLDS_NAMES {
            return Err(AdbError::Corrupt("index registry id counter overflow".into()));
        }

        registry.next_id += 1;
        registry
            .entries
            .push(IndexEntry::new(table.to_string(), IndexId(id), def.clone(), true));

        registry.store(meta)?;
        requirement::require_unique_nulls_not_distinct(meta, def)?;
        requirement::require_column_aliases(meta, def)?;
        requirement::require_entry_names(meta)?;

        Ok(true)
    }

    /// Registers `def` on `table` as ArborDb 1.0.0 did: no row of the index holds names. Returns its entry.
    #[cfg(test)]
    pub(super) fn create_older(meta: &mut MetaTable<'_>, table: &str, def: &IndexDef) -> IndexEntry {
        let mut registry = Self::load(meta).unwrap();
        let older = || IndexEntry::new(table.to_string(), IndexId(registry.next_id), def.clone(), false);
        let (recorded, entry) = (older(), older());

        registry.next_id += 1;
        registry.entries.push(recorded);
        registry.store(meta).unwrap();

        entry
    }

    /// Registers `def` unless an index of its name is registered on `table` already, whatever its definition,
    /// returning whether it registered it: only then does it refuse what [`create`](Self::create) refuses.
    pub(super) fn ensure(meta: &mut MetaTable<'_>, table: &str, def: &IndexDef) -> AdbResult<bool> {
        if Self::has(meta, table, def.name())? {
            return Ok(false);
        }

        Self::create(meta, table, def)
    }
}

#[cfg(test)]
mod tests {
    use std::assert_matches;

    use redb::{Database, backends::InMemoryBackend};

    use super::*;
    use crate::codec::flipped;
    use crate::engine::META_TABLE;
    use crate::index::{IndexColumn, IndexDef};
    use crate::path::VPath;

    fn db() -> Database {
        Database::builder().create_with_backend(InMemoryBackend::new()).unwrap()
    }

    fn def(name: &str, unique: bool) -> IndexDef {
        IndexDef::new(
            String::from(name),
            String::from("users/*"),
            vec![IndexColumn::asc(VPath::root().child_name("age"))],
            unique,
        )
    }

    #[test]
    fn create_is_idempotent_and_allocates_ids() {
        let db = db();
        let txn = db.begin_write().unwrap();

        {
            let mut meta = txn.open_table(META_TABLE).unwrap();

            assert!(RegistryRepository::create(&mut meta, "t", &def("by_age", false)).unwrap());
            // Same definition again: no-op.
            assert!(!RegistryRepository::create(&mut meta, "t", &def("by_age", false)).unwrap());
            // A second index gets the next id.
            assert!(RegistryRepository::create(&mut meta, "t", &def("by_age_u", true)).unwrap());

            assert_eq!(
                RegistryRepository::lookup(&meta, "t", "by_age").unwrap().unwrap().id(),
                IndexId(0)
            );
            assert_eq!(
                RegistryRepository::lookup(&meta, "t", "by_age_u")
                    .unwrap()
                    .unwrap()
                    .id(),
                IndexId(1)
            );
        }

        txn.commit().unwrap();
    }

    #[test]
    fn a_read_of_the_registry_ends_whichever_bit_of_it_flips() {
        let db = db();
        let txn = db.begin_write().unwrap();
        let mut meta = txn.open_table(META_TABLE).unwrap();

        let name = IndexColumn::desc(VPath::root().child_name("name")).with_alias(VPath::root().child_name("n"));
        let by_name = IndexDef::new(String::from("by_name"), String::from("users/*"), vec![name], true);
        RegistryRepository::create(&mut meta, "t", &def("by_age", false)).unwrap();
        RegistryRepository::create(&mut meta, "t", &by_name).unwrap();

        let record = meta.get(META_INDEX_REGISTRY_KEY).unwrap().unwrap().value().to_vec();
        for record in flipped(&record) {
            meta.insert(META_INDEX_REGISTRY_KEY, record.as_slice()).unwrap();

            // The path of a column that a flip made no path is an error of its own.
            let indexes = RegistryRepository::for_table(&meta, "t").map(|indexes| indexes.len());
            assert_matches!(
                indexes,
                Ok(0..=2) | Err(AdbError::Corrupt(_)) | Err(AdbError::InvalidPath(_))
            );

            let found = RegistryRepository::has(&meta, "t", "by_nothing");
            assert_matches!(found, Ok(false) | Err(AdbError::Corrupt(_)));
        }
    }

    #[test]
    fn a_new_index_holds_names_and_an_older_one_does_once_it_is_told_to() {
        use crate::{constants::INDEX_ENTRY_NAMES_FEATURE, engine::required_features};

        let db = db();
        let txn = db.begin_write().unwrap();
        let mut meta = txn.open_table(META_TABLE).unwrap();

        RegistryRepository::create_older(&mut meta, "t", &def("by_age", false));

        let holds_names = |meta: &MetaTable<'_>, name: &str| {
            let entry = RegistryRepository::lookup(meta, "t", name).unwrap().unwrap();

            (entry.id(), entry.holds_names())
        };
        assert_eq!(holds_names(&meta, "by_age"), (IndexId(0), false));

        // An index that exists already keeps the form of its rows.
        assert!(!RegistryRepository::create(&mut meta, "t", &def("by_age", false)).unwrap());
        assert!(!RegistryRepository::ensure(&mut meta, "t", &def("by_age", true)).unwrap());
        assert_eq!(holds_names(&meta, "by_age"), (IndexId(0), false));
        assert!(required_features(&meta).unwrap().is_empty());

        assert!(RegistryRepository::create(&mut meta, "t", &def("by_rank", true)).unwrap());
        assert_eq!(holds_names(&meta, "by_rank"), (IndexId(1), true));
        assert_eq!(holds_names(&meta, "by_age"), (IndexId(0), false));
        assert_eq!(required_features(&meta).unwrap(), [INDEX_ENTRY_NAMES_FEATURE]);

        // Another index of that name, or of that table, keeps its own.
        for (table, name) in [("u", "by_age"), ("t", "by_size")] {
            RegistryRepository::create_older(&mut meta, table, &def(name, false));
        }

        RegistryRepository::hold_names(&mut meta, "t", "by_age").unwrap();
        assert_eq!(holds_names(&meta, "by_age"), (IndexId(0), true));
        assert_eq!(holds_names(&meta, "by_size"), (IndexId(3), false));

        let other = RegistryRepository::lookup(&meta, "u", "by_age").unwrap().unwrap();
        assert!(!other.holds_names());
    }

    #[test]
    fn an_older_index_told_to_hold_names_records_the_requirement() {
        use crate::{constants::INDEX_ENTRY_NAMES_FEATURE, engine::required_features};

        let db = db();
        let txn = db.begin_write().unwrap();
        let mut meta = txn.open_table(META_TABLE).unwrap();

        RegistryRepository::create_older(&mut meta, "t", &def("by_age", false));
        assert!(required_features(&meta).unwrap().is_empty());

        RegistryRepository::hold_names(&mut meta, "t", "by_age").unwrap();
        assert_eq!(required_features(&meta).unwrap(), [INDEX_ENTRY_NAMES_FEATURE]);
    }

    #[test]
    fn an_id_that_would_take_the_bit_of_the_names_is_never_handed_out() {
        let db = db();
        let txn = db.begin_write().unwrap();
        let mut meta = txn.open_table(META_TABLE).unwrap();

        let counting = |next_id: u32| RegistryRepository {
            next_id,
            entries: Vec::new(),
        };

        counting(HOLDS_NAMES - 1).store(&mut meta).unwrap();
        RegistryRepository::create(&mut meta, "t", &def("by_age", false)).unwrap();
        let last = RegistryRepository::lookup(&meta, "t", "by_age").unwrap().unwrap();
        assert_eq!(last.id(), IndexId(HOLDS_NAMES - 1));

        for next_id in [HOLDS_NAMES, u32::MAX] {
            counting(next_id).store(&mut meta).unwrap();

            let created = RegistryRepository::create(&mut meta, "t", &def("by_age", false));
            assert_matches!(created, Err(AdbError::Corrupt(_)));
        }
    }

    #[test]
    fn registering_an_index_whose_nulls_are_not_distinct_records_its_requirement() {
        use crate::{
            constants::{INDEX_ENTRY_NAMES_FEATURE, UNIQUE_NULLS_NOT_DISTINCT_FEATURE},
            engine::required_features,
            index::Nulls,
        };

        let db = db();
        let txn = db.begin_write().unwrap();
        let mut meta = txn.open_table(META_TABLE).unwrap();

        // Neither a plain index nor a unique one whose `Null`s are distinct needs it.
        RegistryRepository::create(&mut meta, "t", &def("by_age", false)).unwrap();
        RegistryRepository::create(&mut meta, "t", &def("by_age_u", true)).unwrap();
        assert_eq!(required_features(&meta).unwrap(), [INDEX_ENTRY_NAMES_FEATURE]);

        let strict = def("by_age_strict", true).with_nulls(Nulls::NotDistinct);
        RegistryRepository::create(&mut meta, "t", &strict).unwrap();
        RegistryRepository::create(&mut meta, "u", &strict).unwrap();
        assert_eq!(
            required_features(&meta).unwrap(),
            [INDEX_ENTRY_NAMES_FEATURE, UNIQUE_NULLS_NOT_DISTINCT_FEATURE]
        );
    }

    #[test]
    fn registering_an_index_with_a_column_that_reads_aliases_records_its_requirement() {
        use crate::{
            constants::{INDEX_COLUMN_ALIASES_FEATURE, INDEX_ENTRY_NAMES_FEATURE},
            engine::required_features,
        };

        let db = db();
        let txn = db.begin_write().unwrap();
        let mut meta = txn.open_table(META_TABLE).unwrap();

        // No column of these reads an alias.
        RegistryRepository::create(&mut meta, "t", &def("by_age", true)).unwrap();
        assert_eq!(required_features(&meta).unwrap(), [INDEX_ENTRY_NAMES_FEATURE]);

        let at = |name: &str| VPath::root().child_name(name);
        let aliased = IndexDef::new(
            String::from("by_years"),
            String::from("users/*"),
            vec![IndexColumn::asc(at("years")).with_alias(at("age"))],
            false,
        );

        RegistryRepository::create(&mut meta, "t", &aliased).unwrap();
        RegistryRepository::create(&mut meta, "t", &def("by_rank", false)).unwrap();
        assert_eq!(
            required_features(&meta).unwrap(),
            [INDEX_ENTRY_NAMES_FEATURE, INDEX_COLUMN_ALIASES_FEATURE]
        );

        // The registry keeps the aliases, and its walk by name steps over them to the next record.
        let entry = RegistryRepository::lookup(&meta, "t", "by_years").unwrap().unwrap();
        assert_eq!(entry.def(), &aliased);
        assert!(RegistryRepository::has(&meta, "t", "by_rank").unwrap());
    }

    #[test]
    fn a_definition_the_registry_cannot_record_is_refused_before_anything_is_registered() {
        let db = db();
        let txn = db.begin_write().unwrap();
        let mut meta = txn.open_table(META_TABLE).unwrap();

        RegistryRepository::create(&mut meta, "t", &def("by_age", false)).unwrap();

        // Under the name of an index already there, it is refused as unrecordable, rather than as another schema.
        for name in ["by_age", "by_size"] {
            let slashed = IndexDef::new(
                String::from(name),
                String::from("users/*"),
                vec![IndexColumn::asc(VPath::root().child_name("size/bytes"))],
                false,
            );

            assert_matches!(
                RegistryRepository::create(&mut meta, "t", &slashed),
                Err(AdbError::InvalidPath(_))
            );
        }

        // The registry holds what it held, and hands out the next id where it would have.
        assert_eq!(RegistryRepository::for_table(&meta, "t").unwrap().len(), 1);
        assert_eq!(
            RegistryRepository::lookup(&meta, "t", "by_age").unwrap().unwrap().def(),
            &def("by_age", false)
        );
        assert!(!RegistryRepository::has(&meta, "t", "by_size").unwrap());

        RegistryRepository::create(&mut meta, "t", &def("by_rank", false)).unwrap();
        assert_eq!(
            RegistryRepository::lookup(&meta, "t", "by_rank").unwrap().unwrap().id(),
            IndexId(1)
        );
    }

    #[test]
    fn same_name_different_def_is_a_schema_mismatch() {
        let db = db();
        let txn = db.begin_write().unwrap();

        {
            let mut meta = txn.open_table(META_TABLE).unwrap();

            assert!(RegistryRepository::create(&mut meta, "t", &def("by_age", false)).unwrap());

            let err = RegistryRepository::create(&mut meta, "t", &def("by_age", true)).unwrap_err();
            assert_matches!(err, AdbError::SchemaMismatch(_));
        }

        txn.commit().unwrap();
    }

    #[test]
    fn has_for_table_and_delete() {
        let db = db();
        let txn = db.begin_write().unwrap();

        {
            let mut meta = txn.open_table(META_TABLE).unwrap();

            RegistryRepository::create(&mut meta, "t", &def("by_age", false)).unwrap();
            RegistryRepository::create(&mut meta, "t", &def("by_age_u", true)).unwrap();
            // A different table may reuse an index name.
            RegistryRepository::create(&mut meta, "other", &def("by_age", false)).unwrap();

            assert!(RegistryRepository::has(&meta, "t", "by_age").unwrap());
            assert!(!RegistryRepository::has(&meta, "t", "missing").unwrap());
            assert_eq!(RegistryRepository::for_table(&meta, "t").unwrap().len(), 2);

            let removed = RegistryRepository::delete(&mut meta, "t", "by_age").unwrap().unwrap();
            assert_eq!(removed.id(), IndexId(0));
            assert!(!RegistryRepository::has(&meta, "t", "by_age").unwrap());
            assert!(RegistryRepository::delete(&mut meta, "t", "by_age").unwrap().is_none());

            // Ids are never reused: the next index gets id 3, not 0.
            RegistryRepository::create(&mut meta, "t", &def("by_age", false)).unwrap();
            assert_eq!(
                RegistryRepository::lookup(&meta, "t", "by_age").unwrap().unwrap().id(),
                IndexId(3)
            );
        }

        txn.commit().unwrap();
    }
}
