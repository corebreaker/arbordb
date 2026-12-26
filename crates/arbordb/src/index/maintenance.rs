//! Write-time index maintenance.
//!
//! A mutation keeps every index in sync by re-indexing the entities it could have
//! affected — those the mutation's access path passes through (see
//! [`Pattern::affected_entities`]). The caller brackets the mutation: [`delete`]
//! the affected entities' current entries *before* the change, apply the change,
//! then [`insert`] the entries the new state implies. Because an entry's key is a
//! pure function of the entity's column values and key, this delete-then-insert
//! cleanly covers creation, replacement, column edits, and removal without diffing.
//!
//! A unique index may refuse an entry the new state implies, once the change is applied:
//! when one [may refuse](may_refuse) what a mutation lands, the caller records every row both steps change
//! in an [`IndexJournal`], so that a refused mutation puts the index back as it found it.
//!
//! A column reads its path, else the first of its aliases where a vnode stands;
//! one that finds no vnode there, or no leaf, yields `Null`, so an entity always produces a well-formed key.
//! Under a unique index such a tuple never collides unless the index treats `Null`s as not distinct
//! (see [`PhysicalEntry`]); [`insert`] reports when it keeps one distinct,
//! which the database must then record it requires (see [`requirement`](super::requirement)).

use super::{
    IndexId,
    IndexJournal,
    definitions::{IndexColumn, IndexDef},
    key,
    pattern::Pattern,
    physical::{IndexTable, PhysicalEntry},
    registry::IndexEntry,
};
use crate::{
    codec::{ArchivedValue, Depth},
    data::Scalar,
    engine::{entry_split, EntryBytes, EntryKind},
    error::AdbResult,
    path::APath,
    AKey,
};

use redb::ReadableTable;

/// Whether a unique index among `indexes` may refuse what a mutation lands at `path`:
/// one whose pattern [reaches](Pattern::reaches) it, and so may select an entity there, above it or below it.
/// No other index refuses an entry, nor does a unique index give an entry to an entity off the path's line.
pub(crate) fn may_refuse(indexes: &[IndexEntry], path: &APath) -> AdbResult<bool> {
    for entry in indexes {
        if entry.def().unique() && Pattern::parse(entry.def().pattern())?.reaches(path) {
            return Ok(true);
        }
    }

    Ok(false)
}

/// Removes the index entries the affected entities currently have, each recorded in `journal` when one is open.
/// Call before applying a mutation at `scope`, reading entity columns from `data`.
pub(crate) fn delete<R>(
    data: &R,
    index: &mut IndexTable<'_>,
    indexes: &[IndexEntry],
    scope: &APath,
    mut journal: Option<&mut IndexJournal>,
) -> AdbResult<()>
where
    R: ReadableTable<u128, EntryBytes>, {
    for entry in indexes {
        for physical in entries_for(data, entry, scope)? {
            physical.remove(index, journal.as_deref_mut())?;
        }
    }

    Ok(())
}

/// Inserts the index entries the affected entities now imply, each recorded in `journal` when one is open.
/// Call after applying a mutation at `scope`. A unique index rejects an entry whose columns already map
/// to a different entity with [`UniqueViolation`](crate::AdbError::UniqueViolation),
/// unless they hold a `Null` it treats as distinct. The entries inserted before a refusal stay,
/// for `journal` to take back.
///
/// Returns whether it wrote a unique-index entry keeping its `Null` distinct: the
/// transaction must then record the requirement before it commits (see
/// [`require_unique_nulls_distinct`](super::requirement::require_unique_nulls_distinct)).
pub(crate) fn insert<R>(
    data: &R,
    index: &mut IndexTable<'_>,
    indexes: &[IndexEntry],
    scope: &APath,
    mut journal: Option<&mut IndexJournal>,
) -> AdbResult<bool>
where
    R: ReadableTable<u128, EntryBytes>, {
    let mut keeps_null_distinct = false;

    for entry in indexes {
        for physical in entries_for(data, entry, scope)? {
            physical.insert(index, entry.def().name(), journal.as_deref_mut())?;
            keeps_null_distinct |= physical.keeps_null_distinct();
        }
    }

    Ok(keeps_null_distinct)
}

/// Removes every physical entry belonging to `entry`, across all indexed entities.
/// Call when an index is dropped. Its entries occupy one contiguous key block (the
/// same leading id), so a single forward range scan from that id's lower bound,
/// stopping at the first differing id, covers exactly this index (ids are never
/// reused, so no other index shares one).
pub(crate) fn delete_all(index: &mut IndexTable<'_>, entry: &IndexEntry) -> AdbResult<()> {
    let prefix = key::id_prefix(entry.id());

    let mut keys = Vec::new();
    for item in index.range(prefix.as_slice()..)? {
        let (k, _) = item?;
        let bytes = k.value();

        if !bytes.starts_with(&prefix) {
            break;
        }

        keys.push(bytes.to_vec());
    }

    for k in keys {
        index.remove(k.as_slice())?;
    }

    Ok(())
}

/// The physical entries of index `entry` for every entity it matches on `scope`'s line.
fn entries_for<R>(data: &R, entry: &IndexEntry, scope: &APath) -> AdbResult<Vec<PhysicalEntry>>
where
    R: ReadableTable<u128, EntryBytes>, {
    let pattern = Pattern::parse(entry.def().pattern())?;

    pattern
        .affected_entities(data, scope)?
        .into_iter()
        .map(|entity| physical_entry(data, entry.id(), entry.def(), entity))
        .collect()
}

/// The physical entry index `id`, defined by `def`, holds for `entity`, from the
/// entity's current column values.
fn physical_entry<R>(data: &R, id: IndexId, def: &IndexDef, entity: AKey) -> AdbResult<PhysicalEntry>
where
    R: ReadableTable<u128, EntryBytes>, {
    let values = def
        .columns()
        .iter()
        .map(|column| column_scalar(data, entity, column))
        // no-coverage:start — only a corrupted entry or an engine failure fails this
        .collect::<AdbResult<Vec<_>>>()?;
    // no-coverage:stop

    Ok(PhysicalEntry::new(id, def, &values, entity))
}

/// The scalar that `column` reads relative to `entity`:
/// at its path, else at the first of its aliases where a vnode stands,
/// as a derived type loads a field missing at its name from its first alias present.
/// `Null` when the entity is absent or not a file, when no vnode stands at any of those paths,
/// even where a derived type loads the field with its `default` (see the [module docs](crate::index#defaults)),
/// or when the first one found is not a leaf.
fn column_scalar<R>(data: &R, entity: AKey, column: &IndexColumn) -> AdbResult<Scalar>
where
    R: ReadableTable<u128, EntryBytes>, {
    // Borrowed in place: only the one scalar is kept.
    let Some(entry) = data.get(u128::from(entity))? else {
        return Ok(Scalar::Null);
    };

    let (kind, payload) = entry_split(entry.value())?;
    if kind != EntryKind::File {
        return Ok(Scalar::Null);
    }

    // Read however deep the column goes, whatever the database takes: the walk calls nothing at each step.
    // Were it refused, a value stored where the limit was higher could be neither replaced, nor moved, nor removed,
    // each of which takes its entry out of the index.
    let root = ArchivedValue::new(payload, Depth::unlimited())?.root();
    for path in column.paths() {
        if let Some(node) = root.navigate(path)? {
            return Ok(node.scalar_if_leaf()?.unwrap_or(Scalar::Null));
        }
    }

    Ok(Scalar::Null)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::codec::{encode, encode_dir};
    use crate::engine::{data_def, dir_entry, file_entry, INDEX_TABLE, META_TABLE};
    use crate::error::AdbError;
    use crate::index::{registry, scan, IndexColumn, IndexDef};
    use crate::path::VPath;
    use crate::value::Value;

    use redb::{Database, backends::InMemoryBackend};
    use smol_str::SmolStr;
    use std::{assert_matches, collections::BTreeMap};

    fn user(age: i64) -> Value {
        Value::Node(BTreeMap::from([(String::from("age"), Value::Leaf(Scalar::I64(age)))]))
    }

    fn by_age(unique: bool) -> IndexDef {
        IndexDef::new(
            String::from("by_age"),
            String::from("*"),
            vec![IndexColumn::asc(VPath::root().child_name("age"))],
            unique,
        )
    }

    /// Counts the physical entries of index `id`.
    fn count(index: &IndexTable<'_>, id: IndexId) -> usize {
        let prefix = key::id_prefix(id);
        index
            .range(prefix.as_slice()..)
            .unwrap()
            .map(|item| item.unwrap().0.value().to_vec())
            .take_while(|k| k.starts_with(&prefix))
            .count()
    }

    #[test]
    fn only_a_unique_index_whose_pattern_reaches_a_path_may_refuse_what_lands_there() {
        let db = Database::builder().create_with_backend(InMemoryBackend::new()).unwrap();
        let txn = db.begin_write().unwrap();
        let mut meta = txn.open_table(META_TABLE).unwrap();
        let path = |path: &str| APath::parse(path).unwrap();
        let def = |name: &str, pattern: &str, unique: bool| {
            IndexDef::new(
                String::from(name),
                String::from(pattern),
                vec![IndexColumn::asc(VPath::root().child_name("age"))],
                unique,
            )
        };

        // A non-unique index refuses nothing.
        registry::create(&mut meta, "t", &def("by_rank", "*", false)).unwrap();
        assert!(!may_refuse(&registry::for_table(&meta, "t").unwrap(), &path("bob")).unwrap());

        // A unique one may refuse what lands on the line of its entities, `staff/*`: above them, at them or below them.
        registry::create(&mut meta, "t", &def("by_age", "staff/*", true)).unwrap();

        let indexes = registry::for_table(&meta, "t").unwrap();
        assert!(may_refuse(&indexes, &APath::root()).unwrap());
        for at in ["staff", "staff/carol", "staff/carol/badge"] {
            assert!(may_refuse(&indexes, &path(at)).unwrap(), "'{at}'");
        }

        // Off their line, nothing it refuses lands.
        for at in ["bob", "users/bob"] {
            assert!(!may_refuse(&indexes, &path(at)).unwrap(), "'{at}'");
        }
    }

    #[test]
    fn a_column_reads_its_path_else_the_first_of_its_aliases_where_a_vnode_stands() {
        let db = Database::builder().create_with_backend(InMemoryBackend::new()).unwrap();
        let txn = db.begin_write().unwrap();
        let mut data = txn.open_table(data_def("t")).unwrap();

        let at = |name: &str| VPath::root().child_name(name);
        let int = |n: i64| Value::Leaf(Scalar::I64(n));
        let column = IndexColumn::asc(at("total"))
            .with_alias(at("sum"))
            .with_alias(at("amount"));

        let cases = [
            // At its path, whatever its aliases hold.
            (vec![("total", int(9)), ("sum", int(7))], Scalar::I64(9)),
            // Missing there: at the first of its aliases present, in their order.
            (vec![("sum", int(7)), ("amount", int(5))], Scalar::I64(7)),
            (vec![("amount", int(5))], Scalar::I64(5)),
            // The first vnode found ends the search: a `Null` leaf, or a container, which reads as `Null`.
            (
                vec![("total", Value::Leaf(Scalar::Null)), ("sum", int(7))],
                Scalar::Null,
            ),
            (vec![("sum", user(30)), ("amount", int(5))], Scalar::Null),
            // Missing everywhere.
            (vec![("count", int(3))], Scalar::Null),
        ];

        for (fields, expected) in cases {
            let value = Value::Node(
                fields
                    .into_iter()
                    .map(|(name, value)| (String::from(name), value))
                    .collect(),
            );

            let entity = AKey::generate();
            data.insert(
                u128::from(entity),
                file_entry(&encode(&value, Depth::default()).unwrap()).as_slice(),
            )
            .unwrap();

            assert_eq!(column_scalar(&data, entity, &column).unwrap(), expected, "{value:?}");
        }
    }

    #[test]
    fn maintenance_tracks_store_edit_and_remove() {
        let db = Database::builder().create_with_backend(InMemoryBackend::new()).unwrap();
        let txn = db.begin_write().unwrap();

        {
            let mut meta = txn.open_table(META_TABLE).unwrap();
            registry::create(&mut meta, "t", &by_age(false)).unwrap();
            let indexes = registry::for_table(&meta, "t").unwrap();
            let id = indexes[0].id();

            let mut data = txn.open_table(data_def("t")).unwrap();
            let (alice, bob) = (AKey::generate(), AKey::generate());
            data.insert(
                u128::from(alice),
                file_entry(&encode(&user(30), Depth::default()).unwrap()).as_slice(),
            )
            .unwrap();
            data.insert(
                u128::from(bob),
                file_entry(&encode(&user(40), Depth::default()).unwrap()).as_slice(),
            )
            .unwrap();

            let root = BTreeMap::from([(SmolStr::from("alice"), alice), (SmolStr::from("bob"), bob)]);
            data.insert(u128::from(AKey::ROOT), dir_entry(&encode_dir(&root)).as_slice())
                .unwrap();

            let mut index = txn.open_table(INDEX_TABLE).unwrap();

            // Back-fill from the root: both entities get an entry, and a non-unique
            // index never reports keeping a `Null` distinct.
            assert!(!insert(&data, &mut index, &indexes, &APath::root(), None).unwrap());
            assert_eq!(count(&index, id), 2);

            // Edit alice's age: delete the old entry, rewrite the blob, insert the new.
            delete(&data, &mut index, &indexes, &APath::parse("alice").unwrap(), None).unwrap();
            data.insert(
                u128::from(alice),
                file_entry(&encode(&user(31), Depth::default()).unwrap()).as_slice(),
            )
            .unwrap();
            insert(&data, &mut index, &indexes, &APath::parse("alice").unwrap(), None).unwrap();
            assert_eq!(count(&index, id), 2);

            // Remove bob: delete its entry before unlinking.
            delete(&data, &mut index, &indexes, &APath::parse("bob").unwrap(), None).unwrap();
            let mut root = root.clone();
            root.remove("bob");
            data.insert(u128::from(AKey::ROOT), dir_entry(&encode_dir(&root)).as_slice())
                .unwrap();
            assert_eq!(count(&index, id), 1);
        }

        txn.commit().unwrap();
    }

    #[test]
    fn a_unique_index_rejects_a_duplicate_column_value() {
        let db = Database::builder().create_with_backend(InMemoryBackend::new()).unwrap();
        let txn = db.begin_write().unwrap();

        {
            let mut meta = txn.open_table(META_TABLE).unwrap();
            registry::create(&mut meta, "t", &by_age(true)).unwrap();
            let indexes = registry::for_table(&meta, "t").unwrap();

            let mut data = txn.open_table(data_def("t")).unwrap();
            let (alice, bob) = (AKey::generate(), AKey::generate());
            // Both users share age 30.
            data.insert(
                u128::from(alice),
                file_entry(&encode(&user(30), Depth::default()).unwrap()).as_slice(),
            )
            .unwrap();
            data.insert(
                u128::from(bob),
                file_entry(&encode(&user(30), Depth::default()).unwrap()).as_slice(),
            )
            .unwrap();

            let root = BTreeMap::from([(SmolStr::from("alice"), alice), (SmolStr::from("bob"), bob)]);
            data.insert(u128::from(AKey::ROOT), dir_entry(&encode_dir(&root)).as_slice())
                .unwrap();

            let mut index = txn.open_table(INDEX_TABLE).unwrap();

            let err = insert(&data, &mut index, &indexes, &APath::root(), None).unwrap_err();
            assert_matches!(err, AdbError::UniqueViolation { .. });
        }
    }

    #[test]
    fn re_indexing_an_entity_that_holds_another_s_unique_key_is_refused_and_keeps_the_other_s_entry() {
        let db = Database::builder().create_with_backend(InMemoryBackend::new()).unwrap();
        let txn = db.begin_write().unwrap();

        {
            let mut meta = txn.open_table(META_TABLE).unwrap();
            registry::create(&mut meta, "t", &by_age(true)).unwrap();
            let indexes = registry::for_table(&meta, "t").unwrap();
            let id = indexes[0].id();

            let mut data = txn.open_table(data_def("t")).unwrap();
            let (alice, bob) = (AKey::generate(), AKey::generate());
            data.insert(
                u128::from(alice),
                file_entry(&encode(&user(30), Depth::default()).unwrap()).as_slice(),
            )
            .unwrap();

            let root = BTreeMap::from([(SmolStr::from("alice"), alice)]);
            data.insert(u128::from(AKey::ROOT), dir_entry(&encode_dir(&root)).as_slice())
                .unwrap();

            let mut index = txn.open_table(INDEX_TABLE).unwrap();
            insert(&data, &mut index, &indexes, &APath::root(), None).unwrap();

            // bob holds alice's age with no entry of his own, as a write #40 let through left him.
            data.insert(
                u128::from(bob),
                file_entry(&encode(&user(30), Depth::default()).unwrap()).as_slice(),
            )
            .unwrap();

            let root = BTreeMap::from([(SmolStr::from("alice"), alice), (SmolStr::from("bob"), bob)]);
            data.insert(u128::from(AKey::ROOT), dir_entry(&encode_dir(&root)).as_slice())
                .unwrap();

            // Re-indexing bob leaves alice's entry, then refuses his duplicate.
            let mut journal = IndexJournal::default();
            let bob_path = APath::parse("bob").unwrap();
            delete(&data, &mut index, &indexes, &bob_path, Some(&mut journal)).unwrap();

            let err = insert(&data, &mut index, &indexes, &bob_path, Some(&mut journal)).unwrap_err();
            assert_matches!(err, AdbError::UniqueViolation { index } if index == "by_age");

            journal.undo(&mut index).unwrap();

            let age = by_age(true).encode_columns(&[Scalar::I64(30)]);
            let found = scan::scan_prefix(&index, id, &age, true).unwrap();
            assert_eq!(found, [alice]);
            assert_eq!(count(&index, id), 1);
        }
    }

    #[test]
    fn a_unique_index_admits_every_entity_whose_column_reads_null() {
        let db = Database::builder().create_with_backend(InMemoryBackend::new()).unwrap();
        let txn = db.begin_write().unwrap();

        {
            let mut meta = txn.open_table(META_TABLE).unwrap();
            registry::create(&mut meta, "t", &by_age(true)).unwrap();
            let indexes = registry::for_table(&meta, "t").unwrap();
            let id = indexes[0].id();

            // Each way `age` reads as `Null`: absent, a `Null` leaf, not a leaf at all.
            let files = [
                ("absent", Value::Node(BTreeMap::new())),
                (
                    "null",
                    Value::Node(BTreeMap::from([(String::from("age"), Value::Leaf(Scalar::Null))])),
                ),
                ("nested", Value::Node(BTreeMap::from([(String::from("age"), user(30))]))),
            ];

            let mut data = txn.open_table(data_def("t")).unwrap();
            let mut root = BTreeMap::new();
            for (name, value) in files {
                let akey = AKey::generate();
                data.insert(
                    u128::from(akey),
                    file_entry(&encode(&value, Depth::default()).unwrap()).as_slice(),
                )
                .unwrap();
                root.insert(SmolStr::from(name), akey);
            }

            // A directory the pattern matches has no value at all.
            let dir = AKey::generate();
            data.insert(u128::from(dir), dir_entry(&encode_dir(&BTreeMap::new())).as_slice())
                .unwrap();
            root.insert(SmolStr::from("dir"), dir);

            data.insert(u128::from(AKey::ROOT), dir_entry(&encode_dir(&root)).as_slice())
                .unwrap();

            let mut index = txn.open_table(INDEX_TABLE).unwrap();

            // None of the four collides with another: `Null`s are distinct, which
            // `insert` reports so the transaction records the requirement.
            assert!(insert(&data, &mut index, &indexes, &APath::root(), None).unwrap());
            assert_eq!(count(&index, id), 4);

            // All four are still indexed — under `Null`, which a scan can match.
            let null = by_age(true).encode_columns(&[Scalar::Null]);
            assert_eq!(scan::scan_prefix(&index, id, &null, true).unwrap().len(), 4);

            // Removing them all clears the index.
            delete(&data, &mut index, &indexes, &APath::root(), None).unwrap();
            assert_eq!(count(&index, id), 0);
        }
    }
}
