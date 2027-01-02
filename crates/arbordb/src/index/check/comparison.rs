//! [`Comparison`] — the rows that an index holds, beside the entries that the data implies.

use std::collections::HashMap;

use redb::ReadableTable;

use super::{IndexReport, SharedKey, StaleEntry};
use crate::{
    engine::{EngineResult, EntryBytes},
    error::{AdbError, AdbResult},
    index::{
        key,
        maintenance::physical_entry,
        physical::{IndexTable, PhysicalEntry},
        registry::IndexEntry,
        scan,
        Pattern,
    },
    path::APath,
    AKey,
};

/// The rows that an index holds, beside the entries that the data implies:
/// what a check reports of the index, and what a repair changes in it.
///
/// Both have the form that the rows of the index have, with the names that lead to their entities, or with none.
///
/// Repaired, the index holds the rows that its back-fill over the same data would give it, and no other.
/// A repair so changes more than its report tells where ArborDb 1.0.0 wrote the entry of a `Null`:
/// that legacy form is no damage, but gives way to the one that this release writes (see [`PhysicalEntry`]).
pub(crate) struct Comparison {
    /// What the check found.
    report:  IndexReport,
    /// The entries to put in: those of the entities with none, and those in the legacy form.
    lacking: Vec<PhysicalEntry>,
    /// The keys of the rows to take out: the stale ones, and those in the legacy form.
    surplus: Vec<Vec<u8>>,
}

/// The entry that an entity implies.
struct Implied {
    /// The path of the entity.
    path:  APath,
    /// Its entry, from the values that the columns of the index read there.
    entry: PhysicalEntry,
}

impl Comparison {
    /// Compares the rows of index `entry`, in the shared table `index`,
    /// with the entries that the entities of its table `data` imply.
    /// Either is `None` where the file lacks that table, which so holds no row, or no entity.
    ///
    /// It reads the data as the back-fill of an index does: whatever its principal may read,
    /// with no check of the integrity of an a-node, and with no access of it recorded.
    /// Where a column cannot be read from the value of an entity, it fails as that back-fill does,
    /// but with an error that names the entity.
    pub(crate) fn new<D, I>(entry: &IndexEntry, data: Option<&D>, index: Option<&I>) -> AdbResult<Self>
    where
        D: ReadableTable<u128, EntryBytes>,
        I: ReadableTable<&'static [u8], &'static [u8]>, {
        let implied = match data {
            Some(data) => implied_entries(data, entry)?,
            None => Vec::new(),
        };

        let mut lacking = Vec::new();
        let mut surplus = Vec::new();

        // The keys of the rows that hold an implied entry, each with its entity: every other row is stale.
        let mut held = HashMap::new();
        let mut unheld = Vec::new();

        for implied in &implied {
            let row = match index {
                Some(index) => implied.entry.held_at(index)?,
                None => None,
            };

            let Some(key) = row else {
                unheld.push(implied);

                continue;
            };

            held.insert(key, implied.entry.entity());

            if key != implied.entry.key() {
                lacking.push(implied.entry.clone());
                surplus.push(key.to_vec());
            }
        }

        // Several paths may lead to one entity in a corrupted directory: the entry of one of them serves it.
        unheld.retain(|implied| held.get(implied.entry.key()) != Some(&implied.entry.entity()));
        lacking.extend(unheld.iter().map(|implied| implied.entry.clone()));

        let mut stale = Vec::new();
        if let Some(index) = index {
            scan::each_row(index, entry.id(), |key, value| {
                if !held.contains_key(key) {
                    stale.push(key::entity_of(key, value, entry.def().unique()).ok());
                    surplus.push(key.to_vec());
                }

                Ok(())
            })?;
        }

        let report = IndexReport::new(
            entry.def().name(),
            unheld.iter().map(|implied| implied.path.clone()).collect(),
            stale_entries(stale, &implied),
            shared_keys(&implied),
        );

        Ok(Self {
            report,
            lacking,
            surplus,
        })
    }

    /// Whether the index holds the very rows that its back-fill would give it: a repair has nothing to change.
    pub(crate) fn is_in_step(&self) -> bool {
        self.lacking.is_empty() && self.surplus.is_empty()
    }

    /// What the check found.
    pub(crate) fn into_report(self) -> IndexReport {
        self.report
    }

    /// This comparison, where a repair may follow. It fails with [`SharedKeys`](AdbError::SharedKeys),
    /// which holds what the check found, where several entities hold one key:
    /// which of them is to give it up is for the application to tell.
    pub(crate) fn repairable(self) -> AdbResult<Self> {
        if self.report.shared().is_empty() {
            return Ok(self);
        }

        Err(AdbError::SharedKeys {
            report: Box::new(self.report),
        })
    }

    /// Brings `index`, the shared table that was compared, in step with the data.
    /// It fails where no repair may follow the comparison ([`repairable`](Self::repairable)), and changes nothing.
    ///
    /// Returns what the check found, and whether it wrote a unique-index entry keeping its `Null` distinct:
    /// the transaction must then record the requirement before it commits (see [`maintenance::insert`]).
    ///
    /// [`maintenance::insert`]: crate::index::maintenance::insert
    pub(crate) fn repair(self, index: &mut IndexTable<'_>) -> AdbResult<(IndexReport, bool)> {
        let Self {
            report,
            lacking,
            surplus,
        } = self.repairable()?;

        for key in &surplus {
            index.remove(key.as_slice()).engine()?;
        }

        let mut keeps_null_distinct = false;
        for entry in &lacking {
            entry.insert(index, report.index(), None)?;
            keeps_null_distinct |= entry.keeps_null_distinct();
        }

        Ok((report, keeps_null_distinct))
    }
}

/// The entry that each entity of index `entry` implies, in the order of their paths.
/// It fails where a column cannot be read from the value of an entity, with an error that names the entity.
fn implied_entries<D>(data: &D, entry: &IndexEntry) -> AdbResult<Vec<Implied>>
where
    D: ReadableTable<u128, EntryBytes>, {
    let pattern = Pattern::parse(entry.def().pattern())?;
    let entities = pattern.affected_entities(data, &APath::root())?;

    entities
        .into_iter()
        .map(|(names, entity)| {
            let path = pattern.path(names.as_bytes())?;
            let entry = physical_entry(data, entry, entity, &names).map_err(|err| naming(&path, err))?;

            Ok(Implied {
                path,
                entry,
            })
        })
        .collect()
}

/// `error`, by which the read of a column failed, naming the entity at `path` where its value is to blame:
/// one whose bytes cannot be decoded, or those of a page that leads to it, or one in another format
/// than the one of this release. A failure of the system, which no value causes, stays as it is.
fn naming(path: &APath, mut error: AdbError) -> AdbError {
    if let AdbError::Corrupt(reason) | AdbError::SchemaMismatch(reason) = &mut error {
        *reason = format!("'{path}': {reason}");
    }

    error
}

/// The stale entries that lead to `entities`, each with the path of its entity where it is among `implied`.
fn stale_entries(entities: Vec<Option<AKey>>, implied: &[Implied]) -> Vec<StaleEntry> {
    // An index in step with its data, the common case, needs no table of its paths.
    if entities.is_empty() {
        return Vec::new();
    }

    let paths: HashMap<AKey, &APath> = implied
        .iter()
        .map(|implied| (implied.entry.entity(), &implied.path))
        .collect();

    entities
        .into_iter()
        .map(|entity| {
            let path = entity.and_then(|entity| paths.get(&entity).copied()).cloned();

            StaleEntry::new(entity, path)
        })
        .collect()
}

/// The keys that several entities hold among `implied`, in the order of the index.
fn shared_keys(implied: &[Implied]) -> Vec<SharedKey> {
    let mut holders = implied
        .iter()
        .filter(|implied| implied.entry.collides())
        .collect::<Vec<_>>();

    // The sort is stable: the entities that share a key stay in the order of their paths.
    holders.sort_by(|a, b| a.entry.key().cmp(b.entry.key()));

    holders
        .chunk_by(|a, b| a.entry.key() == b.entry.key())
        // Several paths may lead to one entity in a corrupted directory: it shares its key with none.
        .filter(|holders| {
            holders
                .iter()
                .any(|holder| holder.entry.entity() != holders[0].entry.entity())
        })
        .map(|holders| SharedKey::new(holders.iter().map(|holder| holder.path.clone()).collect()))
        .collect()
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use redb::{backends::InMemoryBackend, Database, Table};
    use smol_str::SmolStr;

    use super::*;
    use crate::{
        codec::{encode, encode_dir, Depth, Layout},
        data::Scalar,
        engine::{data_def, dir_entry, file_entry, INDEX_TABLE, META_TABLE},
        index::{registry, IndexColumn, IndexDef},
        path::VPath,
        value::Value,
    };

    /// Compares the rows of `index` with the entries that `data` implies, for the index `entry`.
    fn compare(
        entry: &IndexEntry,
        data: &Table<'_, u128, EntryBytes>,
        index: &IndexTable<'_>,
    ) -> AdbResult<Comparison> {
        Comparison::new(entry, Some(data), Some(index))
    }

    /// The rows of an index, each key beside its value, in key order.
    fn rows(index: &IndexTable<'_>, entry: &IndexEntry) -> Vec<(Vec<u8>, Vec<u8>)> {
        let mut rows = Vec::new();
        scan::each_row(index, entry.id(), |key, value| {
            rows.push((key.to_vec(), value.to_vec()));

            Ok(())
        })
        .unwrap();

        rows
    }

    /// Hands `test` an index of the users by their age, `unique` or not, which holds no entry yet,
    /// then its table, whose root leads by the name of each of `users` to an a-node of its age, and the index table.
    /// The rows of the index hold names, or none where it is `older`, as those of ArborDb 1.0.0.
    fn with_users(
        unique: bool,
        older: bool,
        users: &[(&str, AKey, i64)],
        test: impl FnOnce(&IndexEntry, &mut Table<'_, u128, EntryBytes>, &mut IndexTable<'_>),
    ) {
        let db = Database::builder().create_with_backend(InMemoryBackend::new()).unwrap();
        let txn = db.begin_write().unwrap();

        let columns = vec![IndexColumn::asc(VPath::root().child_name("age"))];
        let def = IndexDef::new(String::from("by_age"), String::from("*"), columns, unique);

        let mut meta = txn.open_table(META_TABLE).unwrap();
        let entry = if older {
            registry::create_older(&mut meta, "t", &def)
        } else {
            registry::create(&mut meta, "t", &def).unwrap();

            registry::lookup(&meta, "t", "by_age").unwrap().unwrap()
        };

        let mut data = txn.open_table(data_def("t")).unwrap();
        for (_, akey, age) in users {
            let user = Value::Node(BTreeMap::from([(String::from("age"), Value::Leaf(Scalar::I64(*age)))]));
            let entry = file_entry(
                Some(AKey::ROOT),
                &encode(&user, Layout::NEWEST, Depth::default()).unwrap(),
            );

            data.insert(u128::from(*akey), entry.as_slice()).unwrap();
        }

        let root = users
            .iter()
            .map(|(name, akey, _)| (SmolStr::from(*name), *akey))
            .collect();
        let root = dir_entry(Some(AKey::ROOT), &encode_dir(&root));
        data.insert(u128::from(AKey::ROOT), root.as_slice()).unwrap();

        test(&entry, &mut data, &mut txn.open_table(INDEX_TABLE).unwrap());
    }

    #[test]
    fn an_entity_that_two_names_lead_to_shares_its_key_with_none() {
        let [ann, cid] = [(); 2].map(|()| AKey::generate());

        for older in [false, true] {
            // Only a corrupted directory holds two names for one a-node: each path is told, but one entry serves both.
            with_users(
                true,
                older,
                &[("ann", ann, 30), ("twin", ann, 30)],
                |entry, data, index| {
                    let comparison = compare(entry, data, index).unwrap();
                    assert_eq!(comparison.report.missing().len(), 2);
                    assert!(comparison.report.shared().is_empty());

                    comparison.repair(index).unwrap();
                    assert_eq!(rows(index, entry).len(), 1);
                    assert!(compare(entry, data, index).unwrap().is_in_step());
                },
            );

            // Another entity that holds the key shares it with both.
            with_users(
                true,
                older,
                &[("ann", ann, 30), ("cid", cid, 30), ("twin", ann, 30)],
                |entry, data, index| {
                    let report = compare(entry, data, index).unwrap().into_report();

                    assert_eq!(report.shared().len(), 1);
                    assert_eq!(report.shared()[0].entities(), report.missing());
                },
            );
        }
    }

    #[test]
    fn a_repair_puts_a_row_back_whichever_of_its_bits_flips() {
        let users = [("ann", 30), ("bob", 40), ("cid", 50)].map(|(name, age)| (name, AKey::generate(), age));

        for (unique, older) in [(false, false), (false, true), (true, false), (true, true)] {
            with_users(unique, older, &users, |entry, data, index| {
                compare(entry, data, index).unwrap().repair(index).unwrap();

                let sound = rows(index, entry);
                assert_eq!(sound.len(), 3);

                // Has the row at `key` give way to another one, which the index then repairs.
                let mut assert_put_back = |key: &[u8], altered_key: &[u8], altered_value: &[u8]| {
                    index.remove(key).unwrap();
                    index.insert(altered_key, altered_value).unwrap();

                    let comparison = compare(entry, data, index).unwrap();
                    assert!(!comparison.is_in_step());
                    assert!(!comparison.report.is_sound());

                    comparison.repair(index).unwrap();
                    assert_eq!(rows(index, entry), sound);
                };

                for (key, value) in &sound {
                    let row = [key.as_slice(), value].concat();
                    for bit in 0..8 * row.len() {
                        let mut altered = row.clone();
                        altered[bit / 8] ^= 1 << (bit % 8);

                        let (altered_key, altered_value) = altered.split_at(key.len());
                        assert_put_back(key, altered_key, altered_value);
                    }

                    // Nor does a value of another length lead to the entity.
                    assert_put_back(key, key, &[value.as_slice(), &[0]].concat());
                }
            });
        }
    }

    #[test]
    fn a_check_names_the_value_that_it_cannot_read_whichever_of_its_bits_flips() {
        let [ann, bob] = [(); 2].map(|()| AKey::generate());

        with_users(
            false,
            false,
            &[("ann", ann, 30), ("bob", bob, 40)],
            |entry, data, index| {
                let sound = data.get(u128::from(bob)).unwrap().unwrap().value().to_vec();

                // A flip that leaves the value readable, with another age or with none, fails no check.
                let mut failures = Vec::new();
                for bit in 0..8 * sound.len() {
                    let mut altered = sound.clone();
                    altered[bit / 8] ^= 1 << (bit % 8);
                    data.insert(u128::from(bob), altered.as_slice()).unwrap();

                    if let Err(error) = compare(entry, data, index) {
                        assert!(error.to_string().contains("'bob': "), "bit {bit}: {error}");
                        failures.push(error);
                    }
                }

                // One byte tells the format of the value, and one bit of the tag of the entry, where the value starts.
                // The other failures find bytes that cannot be decoded.
                let of_another_format = failures
                    .iter()
                    .filter(|error| matches!(error, AdbError::SchemaMismatch(_)))
                    .count();
                assert_eq!(of_another_format, 9);
                assert!(failures.len() > of_another_format);
            },
        );
    }

    #[test]
    fn a_failure_of_the_system_names_no_value() {
        let failure = AdbError::Io(std::io::Error::other("the disk is gone"));

        assert_eq!(
            naming(&APath::parse("bob").unwrap(), failure).to_string(),
            "I/O error: the disk is gone"
        );
    }
}
