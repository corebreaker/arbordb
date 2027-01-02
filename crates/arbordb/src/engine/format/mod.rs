//! The on-disk formats of a database: what tells one from another stands behind one trait, [`Format`].
//!
//! A database keeps the format that it was created with. Its `$metadata` records the version of it,
//! and the open picks the implementation that goes with it ([`of_version`]):
//!
//! - [`Format1`] is that of the databases that ArborDb 1.0.0 created. This release opens them, and writes nothing in
//!   them that would have them be of another one. Where an a-node stands, only a pass over its table tells.
//! - [`Format2`] is that of the databases that this release creates. The entry of each a-node records its parent, the
//!   directory that holds it, which leads from an a-node up to the root, the metadata record the platform that created
//!   the database (see the `platform` module), and the objects of a value share the names of their fields
//!   ([`Layout::V2`]). ArborDb 1.0.0 refuses to open such a database, whose format is past its own.
//!
//! The entries tell their form by themselves (see the `entry` module), and so do the values that they hold,
//! so that a read by a path asks for no format:
//! a format decides what a write puts in an entry, and how a read finds the way to an a-node known by its key.

mod format_1;
mod format_2;

use std::fmt::Debug;

use redb::Table;

use self::{format_1::Format1, format_2::Format2};
use super::{Directories, EntryBytes};
use crate::{
    codec::Layout,
    error::{AdbError, AdbResult},
    AKey,
};

/// What an on-disk format of a database has of its own (see the module docs).
pub(crate) trait Format: Debug + Send + Sync {
    /// What the entry of an a-node records of `parent`, the directory that holds it: its key, or nothing.
    /// The root, which no directory holds, is its own parent.
    fn recorded_parent(&self, parent: AKey) -> Option<AKey>;

    /// The version of the layout that each value is written in.
    fn value_layout(&self) -> Layout;

    /// The directories that lead down to `akey`, any a-node of `table` but the root:
    /// the root first, and its parent last. `None` where no a-node has that key.
    ///
    /// It fails with [`Corrupt`](AdbError::Corrupt) where the entries of the table lead to it by no such way.
    fn way_to(&self, table: &dyn Directories, akey: AKey) -> AdbResult<Option<Vec<AKey>>>;

    /// Records in `meta`, the metadata of a new database, the platform that creates it, if this format tells of it.
    fn record_platform(&self, meta: &mut Table<'_, &'static str, EntryBytes>) -> AdbResult<()>;
}

/// The version of the newest format, past which this build opens no database.
const NEWEST: u64 = 2;

/// The version of the format of a database that this build creates: the newest one,
/// but under `--cfg arbordb_format_1`, for the tests to run on databases of the format of ArborDb 1.0.0 too.
pub(super) const NEW_DATABASE: u64 = cfg_select! {
    arbordb_format_1 => 1,
    _ => NEWEST,
};

/// The format of a database that records `version`.
pub(super) fn of_version(version: u64) -> AdbResult<&'static dyn Format> {
    match version {
        1 => Ok(&Format1),
        2 => Ok(&Format2),
        0 => Err(AdbError::Corrupt("invalid on-disk format version".into())),
        _ => Err(AdbError::SchemaMismatch(format!(
            "on-disk format version {version} is newer than this build's {NEWEST}"
        ))),
    }
}

#[cfg(test)]
mod tests {
    use std::{
        assert_matches,
        cell::Cell,
        collections::{BTreeMap, HashMap, HashSet},
    };

    use redb::{backends::InMemoryBackend, Database, ReadableTable};
    use smol_str::SmolStr;

    use super::*;
    use crate::{
        codec::encode_dir,
        constants::META_USIZE_BITS_KEY,
        engine::{dir_entry, file_entry, held_by_entry, name_in_entry, read_head, EntryKind, Head, META_TABLE},
    };

    /// A table in memory, each entry of which a test makes as it needs it.
    #[derive(Default)]
    struct Entries {
        /// The entries, by the key of their a-node.
        entries: HashMap<AKey, Vec<u8>>,
        /// How many heads were read, and how many times all the directories were asked for.
        heads:   Cell<usize>,
        passes:  Cell<usize>,
    }

    impl Entries {
        /// Puts there directory `akey`, which records `parent`, with `children`.
        fn dir(&mut self, akey: AKey, parent: Option<AKey>, children: &[AKey]) {
            let children: BTreeMap<SmolStr, AKey> = children
                .iter()
                .enumerate()
                .map(|(at, child)| (SmolStr::from(at.to_string()), *child))
                .collect();

            self.entries.insert(akey, dir_entry(parent, &encode_dir(&children)));
        }

        /// Puts there file `akey`, which records `parent`.
        fn file(&mut self, akey: AKey, parent: Option<AKey>) {
            self.entries.insert(akey, file_entry(parent, &[]));
        }

        /// A table of `depth` directories, one in another below the root, the last of which holds a file,
        /// whose entries record what `format` has them record. It tells their keys, the root first, and that of the
        /// file.
        fn nested(format: &dyn Format, depth: usize) -> (Self, Vec<AKey>, AKey) {
            let mut table = Self::default();

            let mut dirs = vec![AKey::ROOT];
            dirs.extend((0..depth).map(|_| AKey::generate()));
            let file = AKey::generate();

            for (at, &dir) in dirs.iter().enumerate() {
                let parent = dirs[at.saturating_sub(1)];
                let child = dirs.get(at + 1).copied().unwrap_or(file);

                table.dir(dir, format.recorded_parent(parent), &[child]);
            }
            table.file(file, format.recorded_parent(dirs[depth]));

            (table, dirs, file)
        }
    }

    impl Directories for Entries {
        fn head(&self, akey: AKey) -> AdbResult<Option<Head>> {
            self.heads.update(|heads| heads + 1);

            self.entries.get(&akey).map(|entry| read_head(entry)).transpose()
        }

        fn directories(&self) -> AdbResult<HashSet<AKey>> {
            self.passes.update(|passes| passes + 1);

            let is_dir = |entry: &[u8]| read_head(entry).unwrap().kind == EntryKind::Dir;

            Ok(self
                .entries
                .iter()
                .filter_map(|(akey, entry)| is_dir(entry).then_some(*akey))
                .collect())
        }

        fn name_in(&self, dir: AKey, akey: AKey) -> AdbResult<Option<SmolStr>> {
            name_in_entry(&self.entries[&dir], akey)
        }

        fn held_by(&self, dir: AKey, among: &HashSet<AKey>) -> AdbResult<Vec<AKey>> {
            held_by_entry(&self.entries[&dir], among)
        }
    }

    /// The two formats.
    const FORMATS: [&dyn Format; 2] = [&Format1, &Format2];

    #[test]
    fn the_way_to_an_a_node_goes_from_the_root_to_its_parent() {
        for format in FORMATS {
            for depth in [0, 1, 5, 200] {
                let (table, dirs, file) = Entries::nested(format, depth);
                assert_eq!(format.way_to(&table, file).unwrap(), Some(dirs.clone()), "{format:?}");

                for at in 1..=depth {
                    let way = format.way_to(&table, dirs[at]).unwrap();

                    assert_eq!(way.as_deref(), Some(&dirs[..at]), "{format:?}");
                }

                assert_eq!(format.way_to(&table, AKey::generate()).unwrap(), None, "{format:?}");
            }
        }
    }

    #[test]
    fn it_is_found_among_the_directories_that_lead_elsewhere() {
        for format in FORMATS {
            let mut table = Entries::default();
            let recorded = |parent| format.recorded_parent(parent);

            // Three directories in the root, each of which holds three others, with a file in each.
            let dirs = [(); 3].map(|()| AKey::generate());
            table.dir(AKey::ROOT, recorded(AKey::ROOT), &dirs);

            let mut files = Vec::new();
            for dir in dirs {
                let below = [(); 3].map(|()| AKey::generate());
                table.dir(dir, recorded(AKey::ROOT), &below);

                for held in below {
                    let file = AKey::generate();
                    table.dir(held, recorded(dir), &[file]);
                    table.file(file, recorded(held));

                    files.push((file, vec![AKey::ROOT, dir, held]));
                }
            }

            for (file, way) in files {
                assert_eq!(format.way_to(&table, file).unwrap(), Some(way), "{format:?}");
            }
        }
    }

    #[test]
    fn the_first_format_takes_one_pass_over_the_table_and_the_second_one_reads_the_way_up_alone() {
        let (table, _, file) = Entries::nested(&Format1, 50);
        Format1.way_to(&table, file).unwrap();
        assert_eq!(table.passes.get(), 1);

        let (table, _, file) = Entries::nested(&Format2, 50);
        Format2.way_to(&table, file).unwrap();
        assert_eq!((table.passes.get(), table.heads.get()), (0, 51));
    }

    /// Asserts that no way leads to `akey` in `table` for `format`, whose refusal tells `why`.
    #[track_caller]
    fn assert_no_way(format: &dyn Format, table: &Entries, akey: AKey, why: &str) {
        let way = format.way_to(table, akey);

        assert_matches!(way, Err(AdbError::Corrupt(told)) if told.contains(why), "{why}");
    }

    #[test]
    fn a_way_that_corrupted_entries_break_is_told_as_corrupted() {
        for format in FORMATS {
            // An a-node that no directory holds, or whose entry records none.
            let (mut table, ..) = Entries::nested(format, 2);
            let lost = AKey::generate();
            table.file(lost, None);

            let why = ["no directory holds the a-node", "records no parent"];
            assert_no_way(
                format,
                &table,
                lost,
                why[usize::from(format.recorded_parent(lost).is_some())],
            );
        }

        // Two names that lead to one directory, or back to one above it.
        for again in [1, 0] {
            let (mut table, dirs, file) = Entries::nested(&Format1, 3);
            table.dir(dirs[1], None, &[dirs[2], dirs[again]]);

            assert_no_way(&Format1, &table, file, "several names lead to the a-node");
        }

        // A parent that is gone, or that is a file.
        let (mut table, dirs, file) = Entries::nested(&Format2, 3);
        table.entries.remove(&dirs[2]);
        assert_no_way(&Format2, &table, file, "as its parent, no directory");
        table.file(dirs[2], Some(dirs[1]));
        assert_no_way(&Format2, &table, file, "as its parent, no directory");

        // A parent that stands below its a-node, or that is the a-node itself.
        for below in [1, 2, 3] {
            let (mut table, dirs, file) = Entries::nested(&Format2, 3);
            table.dir(dirs[1], Some(dirs[below]), &[dirs[2]]);

            assert_no_way(&Format2, &table, file, "stands below itself");
        }
    }

    #[test]
    fn a_new_database_of_the_second_format_alone_records_its_platform() {
        for (format, bits) in FORMATS.into_iter().zip([None, Some(usize::BITS)]) {
            let db = Database::builder().create_with_backend(InMemoryBackend::new()).unwrap();
            let txn = db.begin_write().unwrap();
            let mut meta = txn.open_table(META_TABLE).unwrap();
            format.record_platform(&mut meta).unwrap();

            let record = meta.get(META_USIZE_BITS_KEY).unwrap();
            assert_eq!(
                record.map(|record| record.value().to_vec()),
                bits.map(|bits| bits.to_be_bytes().to_vec()),
                "{format:?}"
            );
        }
    }

    #[test]
    fn each_version_up_to_the_newest_has_a_format_of_its_own() {
        let parent = AKey::generate();

        let (first, second) = (of_version(1).unwrap(), of_version(2).unwrap());
        assert_eq!(first.recorded_parent(parent), None);
        assert_eq!(second.recorded_parent(parent), Some(parent));
        assert_eq!(first.value_layout(), Layout::V1);
        assert_eq!(second.value_layout(), Layout::V2);

        assert_matches!(of_version(0), Err(AdbError::Corrupt(_)));
        assert_matches!(of_version(NEWEST + 1), Err(AdbError::SchemaMismatch(_)));
        assert_matches!(of_version(u64::MAX), Err(AdbError::SchemaMismatch(_)));
    }

    #[test]
    fn a_new_database_takes_the_newest_format_but_in_the_tests_of_the_first_one() {
        assert_eq!(NEW_DATABASE, if cfg!(arbordb_format_1) { 1 } else { NEWEST });
    }
}
