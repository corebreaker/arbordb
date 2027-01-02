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
//!
//! In an index whose rows [hold them](IndexEntry::holds_names), each entry tells as well the names that lead
//! to its entity. A mutation that changes one of them, the move of a directory above the entity,
//! affects the entity as any other does, and so has its entry written anew.

use redb::ReadableTable;

use super::{
    IndexJournal,
    definitions::{IndexColumn, IndexDef},
    names::Names,
    pattern::Pattern,
    physical::{IndexTable, PhysicalEntry},
    registry::IndexEntry,
    Span,
};
use crate::{
    codec::{ArchivedNode, ArchivedValue, Depth},
    data::Scalar,
    engine::{entry_split, EngineResult, EntryBytes, EntryKind},
    error::AdbResult,
    path::APath,
    AKey,
};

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
/// [`DbInner::unique_nulls_distinct`](crate::db::DbInner::unique_nulls_distinct)).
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
/// Call when an index is dropped.
pub(crate) fn delete_all(index: &mut IndexTable<'_>, entry: &IndexEntry) -> AdbResult<()> {
    index.retain_in(Span::of(entry.id()).keys(), |_, _| false).engine()?;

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
        .map(|(names, entity)| physical_entry(data, entry, entity, &names))
        .collect()
}

/// The physical entry that index `index` holds for `entity`, to which `names` lead,
/// from the entity's current column values: each is `Null` where it holds no value, as a directory,
/// or an a-node that is gone.
pub(super) fn physical_entry<R>(data: &R, index: &IndexEntry, entity: AKey, names: &Names) -> AdbResult<PhysicalEntry>
where
    R: ReadableTable<u128, EntryBytes>, {
    let def = index.def();

    // Borrowed in place: only the scalars of the columns are kept.
    let entry = data.get(u128::from(entity)).engine()?;
    let value = match &entry {
        Some(entry) => match entry_split(entry.value())? {
            (EntryKind::File, value) => Some(value),
            (EntryKind::Dir, _) => None,
        },
        None => None,
    };

    let values = match value {
        Some(value) => column_scalars(def, value)?,
        None => vec![Scalar::Null; def.columns().len()],
    };

    let told = index.holds_names().then_some((names, value.is_some()));

    Ok(PhysicalEntry::new(index.id(), def, &values, entity, told))
}

/// The scalar that each column of `def` reads in the value that `blob` holds, in their order.
///
/// Each is read however deep it goes, whatever the database takes: the walk calls nothing at each step.
/// Were it refused, a value stored where the limit was higher could be neither replaced, nor moved, nor removed,
/// each of which takes its entry out of the index.
pub(crate) fn column_scalars(def: &IndexDef, blob: &[u8]) -> AdbResult<Vec<Scalar>> {
    let root = ArchivedValue::new(blob, Depth::unlimited())?.root();

    def.columns().iter().map(|column| column_scalar(root, column)).collect()
}

/// The scalar that `column` reads in the value whose root is `root`:
/// at its path, else at the first of its aliases where a vnode stands,
/// as a derived type loads a field missing at its name from its first alias present.
/// `Null` when no vnode stands at any of those paths,
/// even where a derived type loads the field with its `default` (see the [module docs](crate::index#defaults)),
/// or when the first one found is not a leaf.
fn column_scalar(root: ArchivedNode<'_>, column: &IndexColumn) -> AdbResult<Scalar> {
    for path in column.paths() {
        if let Some(node) = root.navigate(path)? {
            return Ok(node.scalar_if_leaf()?.unwrap_or(Scalar::Null));
        }
    }

    Ok(Scalar::Null)
}

#[cfg(test)]
mod tests {
    use std::{
        assert_matches,
        collections::BTreeMap,
        ops::{Bound, ControlFlow},
    };

    use redb::{Database, backends::InMemoryBackend};
    use smol_str::SmolStr;

    use super::*;
    use crate::codec::{encode, encode_dir, Layout};
    use crate::engine::{data_def, dir_entry, file_entry, INDEX_TABLE, META_TABLE};
    use crate::error::AdbError;
    use crate::index::{key, registry, scan, IndexColumn, IndexDef};
    use crate::path::VPath;
    use crate::value::Value;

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

    /// The entity that each row of index `entry` leads to, where its first columns equal `prefix`.
    fn entities(index: &IndexTable<'_>, entry: &IndexEntry, prefix: &[Scalar]) -> Vec<AKey> {
        let rows = Span::of_query(entry, prefix, &(Bound::Unbounded, Bound::Unbounded)).unwrap();
        let mut entities = Vec::new();
        scan::each_row_of(index, &rows, false, |key, value| {
            entities.push(key::entity_of(key, value, entry.def().unique())?);

            Ok(ControlFlow::Continue(()))
        })
        .unwrap();

        entities
    }

    /// Counts the physical entries of index `entry`.
    fn count(index: &IndexTable<'_>, entry: &IndexEntry) -> usize {
        entities(index, entry, &[]).len()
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
        let at = |name: &str| VPath::root().child_name(name);
        let int = |n: i64| Value::Leaf(Scalar::I64(n));
        let column = IndexColumn::asc(at("total"))
            .with_alias(at("sum"))
            .with_alias(at("amount"));
        let def = IndexDef::new(String::from("by_total"), String::from("*"), vec![column], false);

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

            let blob = encode(&value, Layout::NEWEST, Depth::default()).unwrap();
            assert_eq!(column_scalars(&def, &blob).unwrap(), [expected], "{value:?}");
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

            let mut data = txn.open_table(data_def("t")).unwrap();
            let (alice, bob) = (AKey::generate(), AKey::generate());
            data.insert(
                u128::from(alice),
                file_entry(None, &encode(&user(30), Layout::NEWEST, Depth::default()).unwrap()).as_slice(),
            )
            .unwrap();
            data.insert(
                u128::from(bob),
                file_entry(None, &encode(&user(40), Layout::NEWEST, Depth::default()).unwrap()).as_slice(),
            )
            .unwrap();

            let root = BTreeMap::from([(SmolStr::from("alice"), alice), (SmolStr::from("bob"), bob)]);
            data.insert(u128::from(AKey::ROOT), dir_entry(None, &encode_dir(&root)).as_slice())
                .unwrap();

            let mut index = txn.open_table(INDEX_TABLE).unwrap();

            // Back-fill from the root: both entities get an entry, and a non-unique
            // index never reports keeping a `Null` distinct.
            assert!(!insert(&data, &mut index, &indexes, &APath::root(), None).unwrap());
            assert_eq!(count(&index, &indexes[0]), 2);

            // Edit alice's age: delete the old entry, rewrite the blob, insert the new.
            delete(&data, &mut index, &indexes, &APath::parse("alice").unwrap(), None).unwrap();
            data.insert(
                u128::from(alice),
                file_entry(None, &encode(&user(31), Layout::NEWEST, Depth::default()).unwrap()).as_slice(),
            )
            .unwrap();
            insert(&data, &mut index, &indexes, &APath::parse("alice").unwrap(), None).unwrap();
            assert_eq!(count(&index, &indexes[0]), 2);

            // Remove bob: delete its entry before unlinking.
            delete(&data, &mut index, &indexes, &APath::parse("bob").unwrap(), None).unwrap();
            let mut root = root.clone();
            root.remove("bob");
            data.insert(u128::from(AKey::ROOT), dir_entry(None, &encode_dir(&root)).as_slice())
                .unwrap();
            assert_eq!(count(&index, &indexes[0]), 1);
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
                file_entry(None, &encode(&user(30), Layout::NEWEST, Depth::default()).unwrap()).as_slice(),
            )
            .unwrap();
            data.insert(
                u128::from(bob),
                file_entry(None, &encode(&user(30), Layout::NEWEST, Depth::default()).unwrap()).as_slice(),
            )
            .unwrap();

            let root = BTreeMap::from([(SmolStr::from("alice"), alice), (SmolStr::from("bob"), bob)]);
            data.insert(u128::from(AKey::ROOT), dir_entry(None, &encode_dir(&root)).as_slice())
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

            let mut data = txn.open_table(data_def("t")).unwrap();
            let (alice, bob) = (AKey::generate(), AKey::generate());
            data.insert(
                u128::from(alice),
                file_entry(None, &encode(&user(30), Layout::NEWEST, Depth::default()).unwrap()).as_slice(),
            )
            .unwrap();

            let root = BTreeMap::from([(SmolStr::from("alice"), alice)]);
            data.insert(u128::from(AKey::ROOT), dir_entry(None, &encode_dir(&root)).as_slice())
                .unwrap();

            let mut index = txn.open_table(INDEX_TABLE).unwrap();
            insert(&data, &mut index, &indexes, &APath::root(), None).unwrap();

            // bob holds alice's age with no entry of his own, as a write #40 let through left him.
            data.insert(
                u128::from(bob),
                file_entry(None, &encode(&user(30), Layout::NEWEST, Depth::default()).unwrap()).as_slice(),
            )
            .unwrap();

            let root = BTreeMap::from([(SmolStr::from("alice"), alice), (SmolStr::from("bob"), bob)]);
            data.insert(u128::from(AKey::ROOT), dir_entry(None, &encode_dir(&root)).as_slice())
                .unwrap();

            // Re-indexing bob leaves alice's entry, then refuses his duplicate.
            let mut journal = IndexJournal::default();
            let bob_path = APath::parse("bob").unwrap();
            delete(&data, &mut index, &indexes, &bob_path, Some(&mut journal)).unwrap();

            let err = insert(&data, &mut index, &indexes, &bob_path, Some(&mut journal)).unwrap_err();
            assert_matches!(err, AdbError::UniqueViolation { index } if index == "by_age");

            journal.undo(&mut index).unwrap();

            assert_eq!(entities(&index, &indexes[0], &[Scalar::I64(30)]), [alice]);
            assert_eq!(count(&index, &indexes[0]), 1);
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
                    file_entry(None, &encode(&value, Layout::NEWEST, Depth::default()).unwrap()).as_slice(),
                )
                .unwrap();
                root.insert(SmolStr::from(name), akey);
            }

            // A directory the pattern matches has no value at all.
            let dir = AKey::generate();
            data.insert(
                u128::from(dir),
                dir_entry(None, &encode_dir(&BTreeMap::new())).as_slice(),
            )
            .unwrap();
            root.insert(SmolStr::from("dir"), dir);

            data.insert(u128::from(AKey::ROOT), dir_entry(None, &encode_dir(&root)).as_slice())
                .unwrap();

            let mut index = txn.open_table(INDEX_TABLE).unwrap();

            // None of the four collides with another: `Null`s are distinct, which
            // `insert` reports so the transaction records the requirement.
            assert!(insert(&data, &mut index, &indexes, &APath::root(), None).unwrap());
            assert_eq!(count(&index, &indexes[0]), 4);

            // All four are still indexed — under `Null`, which a scan can match.
            assert_eq!(entities(&index, &indexes[0], &[Scalar::Null]).len(), 4);

            // Removing them all clears the index.
            delete(&data, &mut index, &indexes, &APath::root(), None).unwrap();
            assert_eq!(count(&index, &indexes[0]), 0);
        }
    }
}
