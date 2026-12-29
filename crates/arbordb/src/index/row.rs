//! [`Row`] — what a row of the shared `$index` table tells of its entity, beyond the order that its key gives it.
//!
//! The value of a row holds, one after the other:
//!
//! - the entity, in a unique index alone (see [`key`]);
//! - the [`Names`] that lead to it, in an index whose rows [hold them](IndexEntry::holds_names);
//! - there too, the mark of an entity that holds no value, as a directory does ([`NO_VALUE`]).
//!
//! ArborDb 1.0.0 wrote no names: an index that it registered keeps rows with none until it is repaired,
//! or dropped, then registered again.

use super::{key, names::Names, ordered::KeyReader, registry::IndexEntry, Direction, IndexDef};
use crate::{data::Scalar, error::AdbResult, AKey};

/// The byte that ends the value of a row whose entity holds no value: a directory, which a query skips.
/// It takes no part in a name, in UTF-8, nor ends one.
const NO_VALUE: u8 = 0xFE;

/// What a row of an index tells of its entity.
pub(crate) struct Row<'r> {
    /// The entity.
    entity:  AKey,
    /// The encoded columns, then what ends the key of the row.
    columns: &'r [u8],
    /// The names that lead to the entity, and whether it holds a value:
    /// `None` in an index whose rows tell neither.
    told:    Option<(&'r [u8], bool)>,
}

impl<'r> Row<'r> {
    /// The row of index `entry` at `key`, which holds `value`.
    /// It fails with [`BadKey`](crate::AdbError::BadKey) where the row leads to no entity.
    pub(crate) fn read(entry: &IndexEntry, key: &'r [u8], value: &'r [u8]) -> AdbResult<Self> {
        let unique = entry.def().unique();
        let entity = key::entity_of(key, value, unique)?;

        let told = entry.holds_names().then(|| {
            let told = if unique { &value[key::ENTITY_LEN..] } else { value };

            match told.split_last() {
                Some((&NO_VALUE, names)) => (names, false),
                _ => (told, true),
            }
        });

        Ok(Self {
            entity,
            columns: key::columns_of(key),
            told,
        })
    }

    /// The entity.
    pub(crate) fn entity(&self) -> AKey {
        self.entity
    }

    /// The names that lead to the entity, or `None` in an index whose rows hold none.
    pub(crate) fn names(&self) -> Option<&'r [u8]> {
        self.told.map(|(names, _)| names)
    }

    /// Whether the entity holds a value, or `None` where the row does not tell:
    /// in an index whose rows hold no name, where each column of the row is `Null`,
    /// as those of a directory are, and those of a value may be.
    pub(crate) fn holds_value(&self, def: &IndexDef) -> Option<bool> {
        match self.told {
            Some((_, holds_value)) => Some(holds_value),
            None => (!self.is_all_null(def)).then_some(true),
        }
    }

    /// The value of each column of the row, in their order, for an index that `def` defines.
    /// It fails with [`Corrupt`](crate::AdbError::Corrupt) where the key cannot be decoded.
    pub(crate) fn columns(&self, def: &IndexDef) -> AdbResult<Vec<Scalar>> {
        let mut reader = KeyReader::new(self.columns);

        def.columns()
            .iter()
            .map(|column| reader.scalar(column.direction() == Direction::Desc))
            .collect()
    }

    /// Whether each column of the row is `Null`.
    fn is_all_null(&self, def: &IndexDef) -> bool {
        let mut reader = KeyReader::new(self.columns);

        def.columns()
            .iter()
            .all(|column| reader.steps_over_null(column.direction() == Direction::Desc))
    }
}

/// The value of the row of `entity`, which it holds in a `unique` index alone.
/// Past it, `told` gives the names that lead to the entity, and whether it holds a value,
/// in an index whose rows hold them.
pub(super) fn value_of(entity: AKey, unique: bool, told: Option<(&Names, bool)>) -> Vec<u8> {
    let mut value = Vec::with_capacity(key::ENTITY_LEN + told.map_or(0, |(names, _)| names.as_bytes().len() + 1));

    if unique {
        value.extend_from_slice(entity.as_bytes());
    }

    if let Some((names, holds_value)) = told {
        value.extend_from_slice(names.as_bytes());

        if !holds_value {
            value.push(NO_VALUE);
        }
    }

    value
}

#[cfg(test)]
mod tests {
    use std::assert_matches;

    use redb::{backends::InMemoryBackend, Database};

    use super::*;
    use crate::{
        codec::flipped,
        engine::META_TABLE,
        error::AdbError,
        index::{registry, IndexColumn},
        path::VPath,
    };

    /// An index by a name, then by an age in descending order, `unique` or not:
    /// one whose rows hold names, or none where it is `older`.
    fn index(unique: bool, older: bool) -> IndexEntry {
        let at = |name: &str| VPath::root().child_name(name);
        let columns = vec![IndexColumn::asc(at("name")), IndexColumn::desc(at("age"))];
        let def = IndexDef::new(String::from("by_name"), String::from("*/*"), columns, unique);

        let db = Database::builder().create_with_backend(InMemoryBackend::new()).unwrap();
        let txn = db.begin_write().unwrap();
        let mut meta = txn.open_table(META_TABLE).unwrap();
        if older {
            return registry::create_older(&mut meta, "t", &def);
        }

        registry::create(&mut meta, "t", &def).unwrap();

        registry::lookup(&meta, "t", "by_name").unwrap().unwrap()
    }

    /// The key and the value of the row of `entity`, whose columns hold `columns`, in the index `entry`.
    fn row_of(
        entry: &IndexEntry,
        columns: &[Scalar],
        entity: AKey,
        names: &Names,
        holds_value: bool,
    ) -> (Vec<u8>, Vec<u8>) {
        let unique = entry.def().unique();
        let told = entry.holds_names().then_some((names, holds_value));
        let key = key::entry_key(
            entry.id(),
            &entry.def().encode_columns(columns),
            (!unique).then_some(entity),
        );

        (key, value_of(entity, unique, told))
    }

    #[test]
    fn a_row_tells_what_was_written_there() {
        let entity = AKey::generate();
        let ann = [Scalar::Str(String::from("ann")), Scalar::I64(30)];
        let ageless = [ann[0].clone(), Scalar::Null];
        let nulls = [Scalar::Null, Scalar::Null];

        for (unique, older) in [(false, false), (false, true), (true, false), (true, true)] {
            let entry = index(unique, older);

            for names in [
                Names::default().then("ann").then("rex"),
                Names::default().then("").then("\u{FE}"),
            ] {
                // A directory has no value, and so no column but `Null`.
                for (columns, holds_value) in [(&ann, true), (&ageless, true), (&nulls, true), (&nulls, false)] {
                    let (key, value) = row_of(&entry, columns, entity, &names, holds_value);
                    let row = Row::read(&entry, &key, &value).unwrap();

                    assert_eq!(row.entity(), entity);
                    assert_eq!(row.columns(entry.def()).unwrap(), columns);

                    // Without names, a row whose columns are all `Null` leads to a value, or to a directory.
                    let is_null = columns == &nulls;
                    assert_eq!(row.names(), (!older).then_some(names.as_bytes()));
                    assert_eq!(
                        row.holds_value(entry.def()),
                        if older && is_null { None } else { Some(holds_value) }
                    );
                }
            }
        }
    }

    #[test]
    fn a_read_of_a_row_ends_whichever_bit_of_it_flips() {
        let columns = [Scalar::Str(String::from("ann")), Scalar::I64(30)];
        let names = Names::default().then("users").then("ann");

        for (unique, older) in [(false, false), (false, true), (true, false), (true, true)] {
            let entry = index(unique, older);
            let (key, value) = row_of(&entry, &columns, AKey::generate(), &names, true);
            let row = [key.as_slice(), &value].concat();

            for altered in flipped(&row) {
                let (key, value) = altered.split_at(key.len());
                let row = Row::read(&entry, key, value).unwrap();

                assert_matches!(row.columns(entry.def()), Ok(_) | Err(AdbError::Corrupt(_)));
                let _ = row.holds_value(entry.def());
            }

            // Cut short, it leads to no entity, or tells less of it.
            for len in 0..row.len() {
                let (key, value) = row[..len].split_at(len.min(key.len()));

                match Row::read(&entry, key, value) {
                    Ok(row) => {
                        assert_matches!(row.columns(entry.def()), Ok(_) | Err(AdbError::Corrupt(_)));
                        let _ = row.holds_value(entry.def());
                    }
                    Err(error) => assert_matches!(error, AdbError::BadKey { .. }),
                }
            }
        }
    }
}
