//! [`PhysicalEntry`] — one entry of the shared `$index` table, as an entity's column
//! tuple implies it, and how it is written to and removed from that table under its
//! index's uniqueness rule.
//!
//! `Null`s are distinct by default, as in SQL: a unique index enforces uniqueness
//! only over tuples with no `Null` column (a missing field, a `None` and a non-leaf
//! column all read as `Null`). A unique tuple holding a `Null` is keyed like a
//! non-unique entry, its entity key breaking the tie, so any number of entities may
//! share it. An index whose `Null`s are not distinct ([`Nulls::NotDistinct`]) keys
//! every tuple by its columns alone instead, so a `Null`-holding tuple collides too.
//!
//! ArborDb 1.0.0 keyed every unique tuple by its columns alone, `Null`s included, so a
//! database it wrote may still hold a `Null`-holding tuple in that *legacy* form.
//! Removing an entry also purges its legacy form, which migrates such an index one
//! entity at a time, as each is next re-indexed. Until then a legacy entry still
//! answers queries, since it carries its entity in the value like every unique entry.
//!
//! An index whose rows [hold the names](super::registry::IndexEntry::holds_names) that lead to their entities
//! has no entry in that form: ArborDb 1.0.0 never wrote it. The value of each of its entries tells more
//! than the entity (see the `row` module), which takes no part in the uniqueness rule.

use redb::{ReadableTable, Table};

use super::{names::Names, row, IndexDef, IndexId, IndexJournal, Nulls, key};
use crate::{
    data::Scalar,
    engine::EngineResult,
    error::{AdbError, AdbResult},
    AKey,
};

/// The writable `$index` table.
pub(crate) type IndexTable<'txn> = Table<'txn, &'static [u8], &'static [u8]>;

/// How an entry takes part in its index's uniqueness rule, which fixes its layout.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Form {
    /// A non-unique index's entry: `id · cols · entity` → no entity.
    Plain,
    /// A unique index's entry over a tuple with no `Null` column, or over any tuple
    /// when the index's `Null`s are not distinct: `id · cols` → entity, so a second
    /// entity with the same tuple collides with it.
    Unique,
    /// A unique index's entry over a tuple holding a `Null` column, when its `Null`s
    /// are distinct: `id · cols · entity` → entity, so it never collides.
    NullDistinct,
}

/// One entry of the `$index` table, as an entity's column tuple implies it.
#[derive(Clone)]
pub(super) struct PhysicalEntry {
    /// The table key: the index id, the encoded columns and — unless the entry is
    /// [`Form::Unique`] — the entity key.
    key:           Vec<u8>,
    /// What the row that holds the entry holds beside its key (see [`row::value_of`]).
    value:         Vec<u8>,
    /// The indexed entity.
    entity:        AKey,
    /// How the entry takes part in its index's uniqueness rule.
    form:          Form,
    /// Whether ArborDb 1.0.0 may have written the entry in its legacy form.
    may_be_legacy: bool,
}

impl PhysicalEntry {
    /// The entry that index `id`, defined by `def`, holds for `entity`, whose column
    /// values (one per column, in column order) are `values`.
    /// In an index whose rows hold names, `told` gives those that lead to the entity, and whether it holds a value.
    pub(super) fn new(
        id: IndexId,
        def: &IndexDef,
        values: &[Scalar],
        entity: AKey,
        told: Option<(&Names, bool)>,
    ) -> Self {
        let form = if !def.unique() {
            Form::Plain
        } else if def.nulls() == Nulls::Distinct && values.iter().any(|value| matches!(value, Scalar::Null)) {
            Form::NullDistinct
        } else {
            Form::Unique
        };

        let tie_break = (form != Form::Unique).then_some(entity);

        Self {
            key: key::entry_key(id, &def.encode_columns(values), tie_break),
            value: row::value_of(entity, def.unique(), told),
            entity,
            form,
            may_be_legacy: form == Form::NullDistinct && told.is_none(),
        }
    }

    /// The key of the row that holds the entry.
    pub(super) fn key(&self) -> &[u8] {
        &self.key
    }

    /// The indexed entity.
    pub(super) fn entity(&self) -> AKey {
        self.entity
    }

    /// Whether another entity with the same tuple takes the same key, which its index then gives to one of them alone:
    /// the key of any other entry ends with its entity.
    pub(super) fn collides(&self) -> bool {
        self.form == Form::Unique
    }

    /// Whether this is a unique entry keeping its `Null` distinct — a layout
    /// ArborDb 1.0.0 cannot maintain, so a database holding one must record that a
    /// reader has to understand it.
    pub(super) fn keeps_null_distinct(&self) -> bool {
        self.form == Form::NullDistinct
    }

    /// The key of the entry in its legacy form, `id · cols`, which holds the value of the entry too, the entity:
    /// that of a [`Form::NullDistinct`] entry alone, in an index whose rows hold no names,
    /// since every release keys any other as this one does.
    fn legacy_key(&self) -> Option<&[u8]> {
        self.may_be_legacy
            .then(|| &self.key[..self.key.len() - key::ENTITY_LEN])
    }

    /// Whether a row that holds `value`, at the key of the entry or at that of its legacy form in a unique index,
    /// leads to this entity, whatever else it tells of it.
    fn is_led_to_by(&self, value: &[u8]) -> bool {
        value.starts_with(self.entity.as_bytes())
    }

    /// The key of the row at which `index` holds the entry: its own, else the one of its legacy form.
    /// `None` when neither row is there, or when it holds another value: it leads to another entity,
    /// one that shares the tuple, or one that is gone, or it tells other names than those that lead to this one.
    pub(super) fn held_at<R>(&self, index: &R) -> AdbResult<Option<&[u8]>>
    where
        R: ReadableTable<&'static [u8], &'static [u8]>, {
        for key in [Some(self.key()), self.legacy_key()].into_iter().flatten() {
            if index.get(key).engine()?.is_some_and(|held| held.value() == self.value) {
                return Ok(Some(key));
            }
        }

        Ok(None)
    }

    /// Writes the entry, recorded in `journal` when one is open.
    /// A [`Form::Unique`] entry first fails with [`AdbError::UniqueViolation`], naming index `name`,
    /// when its tuple already maps to another entity, and then writes nothing.
    /// Re-inserting an entity's own entry is fine — [`remove`] deleted it first —,
    /// so this fires only on a genuine collision, including one with an entry
    /// that [`remove`] left because it maps to another entity.
    ///
    /// [`remove`]: Self::remove
    pub(super) fn insert(
        &self,
        index: &mut IndexTable<'_>,
        name: &str,
        journal: Option<&mut IndexJournal>,
    ) -> AdbResult<()> {
        if self.collides()
            && let Some(existing) = index.get(self.key.as_slice()).engine()?
            && !self.is_led_to_by(existing.value())
        {
            return Err(AdbError::UniqueViolation {
                index: name.to_string(),
            });
        }

        let before = index.insert(self.key.as_slice(), self.value.as_slice()).engine()?;
        IndexJournal::record(journal, &self.key, before);

        Ok(())
    }

    /// Deletes the entry, recorded in `journal` when one is open.
    /// A [`Form::Unique`] entry is deleted only while its key maps to this entity:
    /// an entity that holds another's unique tuple, with no entry of its own,
    /// leaves the other's entry in place, for [`insert`] to refuse the duplicate.
    /// A [`Form::NullDistinct`] entry also deletes its legacy form, `id · cols` → entity,
    /// under the same rule: another entity's legacy entry is left for that entity's own re-index to purge.
    ///
    /// [`insert`]: Self::insert
    pub(super) fn remove(&self, index: &mut IndexTable<'_>, mut journal: Option<&mut IndexJournal>) -> AdbResult<()> {
        if self.collides() {
            return self.remove_owned(index, &self.key, journal);
        }

        let before = index.remove(self.key.as_slice()).engine()?;
        IndexJournal::record(journal.as_deref_mut(), &self.key, before);

        match self.legacy_key() {
            Some(legacy) => self.remove_owned(index, legacy, journal),
            None => Ok(()),
        }
    }

    /// Deletes the unique entry at `key`, recorded in `journal` when one is open,
    /// only while it maps to this entity.
    /// It takes the row out first and puts back one that maps to another entity, which then changed nothing:
    /// the entity's own entry, the common case, costs a single removal.
    fn remove_owned(
        &self,
        index: &mut IndexTable<'_>,
        key: &[u8],
        journal: Option<&mut IndexJournal>,
    ) -> AdbResult<()> {
        let Some(before) = index.remove(key).engine()? else {
            return Ok(());
        };

        if self.is_led_to_by(before.value()) {
            IndexJournal::record(journal, key, Some(before));
        } else {
            let other = before.value().to_vec();

            drop(before);
            index.insert(key, other.as_slice()).engine()?;
        }

        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::assert_matches;

    use redb::{Database, backends::InMemoryBackend};

    use super::*;
    use crate::{engine::INDEX_TABLE, index::IndexColumn, path::VPath};

    const ID: IndexId = IndexId(7);

    fn by_age(unique: bool) -> IndexDef {
        IndexDef::new(
            String::from("by_age"),
            String::from("*"),
            vec![IndexColumn::asc(VPath::root().child_name("age"))],
            unique,
        )
    }

    /// The entry of `entity`, whose columns hold `values`, in the index that `def` defines, whose rows hold no names.
    fn entry_of(def: &IndexDef, values: &[Scalar], entity: AKey) -> PhysicalEntry {
        PhysicalEntry::new(ID, def, values, entity, None)
    }

    fn db() -> Database {
        Database::builder().create_with_backend(InMemoryBackend::new()).unwrap()
    }

    /// Every `(key, value)` row the table holds, in key order.
    fn rows(index: &IndexTable<'_>) -> Vec<(Vec<u8>, Vec<u8>)> {
        index
            .iter()
            .unwrap()
            .map(|item| {
                let (key, value) = item.unwrap();
                (key.value().to_vec(), value.value().to_vec())
            })
            .collect()
    }

    #[test]
    fn the_form_fixes_the_key_and_value_layout() {
        let entity = AKey::generate();
        let stored = entity.into_bytes().to_vec();
        let age = by_age(false).encode_columns(&[Scalar::I64(30)]);
        let null = by_age(false).encode_columns(&[Scalar::Null]);

        let cases = [
            // Non-unique: the entity breaks the tie in the key; the value is empty.
            (
                false,
                Scalar::Null,
                Form::Plain,
                key::entry_key(ID, &null, Some(entity)),
                Vec::new(),
            ),
            // Unique, no `Null`: the columns alone key it; the value holds the entity.
            (
                true,
                Scalar::I64(30),
                Form::Unique,
                key::entry_key(ID, &age, None),
                stored.clone(),
            ),
            // Unique, holding a `Null`: tie-broken like a non-unique entry, yet the
            // entity is still in the value.
            (
                true,
                Scalar::Null,
                Form::NullDistinct,
                key::entry_key(ID, &null, Some(entity)),
                stored,
            ),
        ];

        let db = db();
        let txn = db.begin_write().unwrap();
        let mut index = txn.open_table(INDEX_TABLE).unwrap();

        for (unique, value, form, key, stored) in cases {
            let entry = entry_of(&by_age(unique), &[value], entity);
            assert_eq!(entry.form, form);

            entry.insert(&mut index, "by_age", None).unwrap();
            assert_eq!(rows(&index), [(key, stored)]);

            entry.remove(&mut index, None).unwrap();
            assert!(rows(&index).is_empty());
        }
    }

    #[test]
    fn only_a_tuple_with_no_null_collides() {
        let (alice, bob) = (AKey::generate(), AKey::generate());
        let unique = by_age(true);

        let db = db();
        let txn = db.begin_write().unwrap();
        let mut index = txn.open_table(INDEX_TABLE).unwrap();

        // Two `Null` tuples: distinct, so both are written.
        entry_of(&unique, &[Scalar::Null], alice)
            .insert(&mut index, "by_age", None)
            .unwrap();
        entry_of(&unique, &[Scalar::Null], bob)
            .insert(&mut index, "by_age", None)
            .unwrap();
        assert_eq!(rows(&index).len(), 2);

        // A present value: re-writing an entity's own entry is fine, a second entity is not.
        let age = [Scalar::I64(30)];
        entry_of(&unique, &age, alice)
            .insert(&mut index, "by_age", None)
            .unwrap();
        entry_of(&unique, &age, alice)
            .insert(&mut index, "by_age", None)
            .unwrap();

        let err = entry_of(&unique, &age, bob)
            .insert(&mut index, "by_age", None)
            .unwrap_err();
        assert_matches!(err, AdbError::UniqueViolation { index: name } if name == "by_age");
    }

    #[test]
    fn a_null_collides_when_nulls_are_not_distinct() {
        let (alice, bob) = (AKey::generate(), AKey::generate());
        let strict = by_age(true).with_nulls(Nulls::NotDistinct);

        let entry = entry_of(&strict, &[Scalar::Null], alice);
        assert_eq!(entry.form, Form::Unique);
        assert!(!entry.keeps_null_distinct());

        let db = db();
        let txn = db.begin_write().unwrap();
        let mut index = txn.open_table(INDEX_TABLE).unwrap();

        entry.insert(&mut index, "by_age", None).unwrap();
        let err = entry_of(&strict, &[Scalar::Null], bob)
            .insert(&mut index, "by_age", None)
            .unwrap_err();
        assert_matches!(err, AdbError::UniqueViolation { index: name } if name == "by_age");

        // Only the default keeps a `Null` distinct, and only in a unique index.
        assert!(entry_of(&by_age(true), &[Scalar::Null], bob).keeps_null_distinct());
        assert!(!entry_of(&by_age(true), &[Scalar::I64(30)], bob).keeps_null_distinct());
        assert!(!entry_of(&by_age(false), &[Scalar::Null], bob).keeps_null_distinct());
    }

    #[test]
    fn an_entry_is_held_at_its_key_or_else_at_that_of_its_legacy_form() {
        let (alice, bob) = (AKey::generate(), AKey::generate());

        let db = db();
        let txn = db.begin_write().unwrap();
        let mut index = txn.open_table(INDEX_TABLE).unwrap();

        for (unique, value) in [(false, Scalar::I64(30)), (true, Scalar::I64(30)), (true, Scalar::Null)] {
            let entry = entry_of(&by_age(unique), &[value], alice);
            assert_eq!(entry.held_at(&index).unwrap(), None);

            entry.insert(&mut index, "by_age", None).unwrap();
            assert_eq!(entry.held_at(&index).unwrap(), Some(entry.key()));

            entry.remove(&mut index, None).unwrap();
        }

        let unique = by_age(true);
        for value in [Scalar::I64(30), Scalar::Null] {
            let columns = unique.encode_columns(std::slice::from_ref(&value));
            let key = key::entry_key(ID, &columns, None);
            let entry = entry_of(&unique, &[value], alice);

            // bob's entry holds the tuple that alice holds too, as ArborDb 1.0.0 keyed it: it does not serve alice.
            index.insert(key.as_slice(), bob.into_bytes().as_slice()).unwrap();
            assert_eq!(entry.held_at(&index).unwrap(), None);

            // alice's own entry, keyed so, serves until the one of today's form is there.
            index.insert(key.as_slice(), alice.into_bytes().as_slice()).unwrap();
            assert_eq!(entry.held_at(&index).unwrap(), Some(key.as_slice()));

            entry.insert(&mut index, "by_age", None).unwrap();
            assert_eq!(entry.held_at(&index).unwrap(), Some(entry.key()));
        }
    }

    #[test]
    fn a_row_that_holds_names_tells_them_past_its_entity_and_whether_it_holds_a_value() {
        let entity = AKey::generate();
        let ann = Names::default().then("ann");

        let db = db();
        let txn = db.begin_write().unwrap();
        let mut index = txn.open_table(INDEX_TABLE).unwrap();

        for (unique, value) in [(false, Scalar::I64(30)), (true, Scalar::I64(30)), (true, Scalar::Null)] {
            let def = by_age(unique);
            let bare = entry_of(&def, std::slice::from_ref(&value), entity);

            for (holds_value, end) in [(true, &b"ann\xFF"[..]), (false, b"ann\xFF\xFE")] {
                let told = PhysicalEntry::new(
                    ID,
                    &def,
                    std::slice::from_ref(&value),
                    entity,
                    Some((&ann, holds_value)),
                );
                assert_eq!(told.form, bare.form);

                // The key is that of a row that holds no names, whose value begins the one here.
                told.insert(&mut index, "by_age", None).unwrap();
                assert_eq!(rows(&index), [(bare.key.clone(), [&bare.value, end].concat())]);

                assert_eq!(told.held_at(&index).unwrap(), Some(told.key()));
                assert_eq!(bare.held_at(&index).unwrap(), None);

                told.remove(&mut index, None).unwrap();
                assert!(rows(&index).is_empty());
            }
        }
    }

    #[test]
    fn the_names_of_a_row_take_no_part_in_the_uniqueness_of_its_key() {
        let (alice, bob) = (AKey::generate(), AKey::generate());
        let unique = by_age(true);
        let age = [Scalar::I64(30)];
        let [ann, eve] = ["ann", "eve"].map(|name| Names::default().then(name));

        let db = db();
        let txn = db.begin_write().unwrap();
        let mut index = txn.open_table(INDEX_TABLE).unwrap();

        // An entity takes its own row again under another name.
        let [first, second] =
            [&ann, &eve].map(|names| PhysicalEntry::new(ID, &unique, &age, alice, Some((names, true))));
        first.insert(&mut index, "by_age", None).unwrap();
        second.insert(&mut index, "by_age", None).unwrap();
        assert_eq!(first.held_at(&index).unwrap(), None);
        assert_eq!(second.held_at(&index).unwrap(), Some(second.key()));

        // Another entity takes neither, even under the same name.
        let other = PhysicalEntry::new(ID, &unique, &age, bob, Some((&eve, true)));
        assert_matches!(
            other.insert(&mut index, "by_age", None),
            Err(AdbError::UniqueViolation { .. })
        );

        other.remove(&mut index, None).unwrap();
        assert_eq!(rows(&index).len(), 1);

        // Whatever the names that it tells, the row goes with its entity.
        first.remove(&mut index, None).unwrap();
        assert!(rows(&index).is_empty());
    }

    #[test]
    fn an_index_whose_rows_hold_names_has_no_legacy_form() {
        let entity = AKey::generate();
        let unique = by_age(true);
        let legacy = key::entry_key(ID, &unique.encode_columns(&[Scalar::Null]), None);

        let db = db();
        let txn = db.begin_write().unwrap();
        let mut index = txn.open_table(INDEX_TABLE).unwrap();
        index.insert(legacy.as_slice(), entity.into_bytes().as_slice()).unwrap();

        // A row in that form is none of its entry, which leaves it where it is.
        let told = PhysicalEntry::new(ID, &unique, &[Scalar::Null], entity, Some((&Names::default(), true)));
        assert_eq!(told.held_at(&index).unwrap(), None);

        told.remove(&mut index, None).unwrap();
        assert_eq!(rows(&index).len(), 1);
    }

    #[test]
    fn removing_a_unique_entry_leaves_another_entity_s() {
        let (alice, bob) = (AKey::generate(), AKey::generate());
        let unique = by_age(true);
        let age = [Scalar::I64(30)];
        let key = key::entry_key(ID, &unique.encode_columns(&age), None);

        let db = db();
        let txn = db.begin_write().unwrap();
        let mut index = txn.open_table(INDEX_TABLE).unwrap();

        // alice's entry holds the tuple bob holds too, with no entry of his own.
        entry_of(&unique, &age, alice)
            .insert(&mut index, "by_age", None)
            .unwrap();

        // Removing bob's entry leaves alice's, which the insertion of bob's then refuses.
        let mut journal = IndexJournal::default();
        let entry = entry_of(&unique, &age, bob);

        entry.remove(&mut index, Some(&mut journal)).unwrap();
        assert_eq!(rows(&index), [(key.clone(), alice.into_bytes().to_vec())]);

        let err = entry.insert(&mut index, "by_age", Some(&mut journal)).unwrap_err();
        assert_matches!(err, AdbError::UniqueViolation { index: name } if name == "by_age");

        // Neither step changed a row, so the journal has nothing to take back.
        journal.undo(&mut index).unwrap();
        assert_eq!(rows(&index), [(key, alice.into_bytes().to_vec())]);

        // Removing alice's deletes it.
        entry_of(&unique, &age, alice).remove(&mut index, None).unwrap();
        assert!(rows(&index).is_empty());
    }

    #[test]
    fn removing_a_null_entry_purges_only_its_own_legacy_form() {
        let (alice, bob) = (AKey::generate(), AKey::generate());
        let unique = by_age(true);
        let legacy = key::entry_key(ID, &unique.encode_columns(&[Scalar::Null]), None);

        let db = db();
        let txn = db.begin_write().unwrap();
        let mut index = txn.open_table(INDEX_TABLE).unwrap();

        // alice's `Null` tuple as ArborDb 1.0.0 keyed it, and bob's in today's form.
        index.insert(legacy.as_slice(), alice.into_bytes().as_slice()).unwrap();
        entry_of(&unique, &[Scalar::Null], bob)
            .insert(&mut index, "by_age", None)
            .unwrap();

        // Removing bob's entry leaves the legacy one, which is alice's.
        entry_of(&unique, &[Scalar::Null], bob)
            .remove(&mut index, None)
            .unwrap();
        assert_eq!(rows(&index), [(legacy.clone(), alice.into_bytes().to_vec())]);

        // Removing alice's purges it.
        entry_of(&unique, &[Scalar::Null], alice)
            .remove(&mut index, None)
            .unwrap();
        assert!(rows(&index).is_empty());
    }
}
