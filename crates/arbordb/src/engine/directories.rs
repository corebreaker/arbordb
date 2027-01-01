//! [`Directories`] — the directories of a table, for a [`Format`](super::Format) to find those that lead to an a-node.

use std::collections::HashSet;

use redb::ReadableTable;
use smol_str::SmolStr;

use super::{
    entry::{entry_split, get_entry_kind, Head},
    errors::EngineResult,
    functions::EntryBytes,
    EntryKind,
};

use crate::{codec::ArchivedDir, error::AdbResult, AKey};

/// The directories of one table, as the transaction that reads it sees them:
/// a snapshot as they were committed, a writer with its own changes.
///
/// None of its answers was verified on a protected database, nor any right checked:
/// the caller does both, before it draws anything from them.
pub(crate) trait Directories {
    /// What the head of the entry of `akey` tells, whether it is a directory or a file,
    /// or `None` where no a-node has that key.
    fn head(&self, akey: AKey) -> AdbResult<Option<Head>>;

    /// The keys of all the directories of the table. It goes through the whole of it.
    fn directories(&self) -> AdbResult<HashSet<AKey>>;

    /// The name under which directory `dir` holds the a-node `akey`, or `None` where it does not.
    fn name_in(&self, dir: AKey, akey: AKey) -> AdbResult<Option<SmolStr>>;

    /// The a-nodes of `among` that directory `dir` holds.
    fn held_by(&self, dir: AKey, among: &HashSet<AKey>) -> AdbResult<Vec<AKey>>;
}

/// The keys of the directories of `table`, each entry of which it looks at.
///
/// It leaves out an entry whose kind cannot be read: should an a-node be sought below that one,
/// no directory is found to hold it, and the read that needs it fails, where any other one passes.
pub(crate) fn directories_of<R>(table: &R) -> AdbResult<HashSet<AKey>>
where
    R: ReadableTable<u128, EntryBytes>, {
    let mut directories = HashSet::new();
    let mut rows = table.iter().engine()?;

    loop {
        // The row is read where the engine left it: a `?` would move it, and so copy each one.
        let row = rows.next();
        let Some(Ok((akey, entry))) = &row else {
            return row.transpose().map(|_| directories).engine();
        };

        if let Ok(EntryKind::Dir) = get_entry_kind(entry.value()) {
            directories.insert(AKey::from(akey.value()));
        }
    }
}

/// The name under which the directory of `entry` holds the a-node `akey`,
/// or `None` where it does not, or where the entry is that of a file.
pub(crate) fn name_in_entry(entry: &[u8], akey: AKey) -> AdbResult<Option<SmolStr>> {
    let Some(children) = children(entry)? else {
        return Ok(None);
    };

    match children.entries_of(|child| child == akey).next() {
        Some(found) => Ok(Some(SmolStr::from(found?.0))),
        None => Ok(None),
    }
}

/// The a-nodes of `among` that the directory of `entry` holds: none where the entry is that of a file.
pub(crate) fn held_by_entry(entry: &[u8], among: &HashSet<AKey>) -> AdbResult<Vec<AKey>> {
    let Some(children) = children(entry)? else {
        return Ok(Vec::new());
    };

    children
        .entries_of(|child| among.contains(&child))
        .map(|found| found.map(|(_, child)| child))
        .collect()
}

/// The children that `entry` lists, or `None` where it is that of a file.
fn children(entry: &[u8]) -> AdbResult<Option<ArchivedDir<'_>>> {
    match entry_split(entry)? {
        (EntryKind::Dir, payload) => Ok(Some(ArchivedDir::new(payload)?)),
        (EntryKind::File, _) => Ok(None),
    }
}

#[cfg(test)]
mod tests {
    use std::{assert_matches, collections::BTreeMap};

    use redb::{backends::InMemoryBackend, Database};

    use super::{
        super::entry::{dir_entry, file_entry},
        *,
    };
    use crate::{codec::encode_dir, engine::data_def, error::AdbError};

    /// The entry of a directory of `children`, in the root.
    fn directory(children: &[(&str, AKey)]) -> Vec<u8> {
        let children: BTreeMap<SmolStr, AKey> = children
            .iter()
            .map(|(name, child)| (SmolStr::from(*name), *child))
            .collect();

        dir_entry(Some(AKey::ROOT), &encode_dir(&children))
    }

    #[test]
    fn a_directory_tells_the_name_of_each_of_its_children_and_a_file_that_of_none() {
        let [ann, bob, other] = [(); 3].map(|()| AKey::generate());
        let entry = directory(&[("ann", ann), ("bob", bob)]);

        assert_eq!(name_in_entry(&entry, ann).unwrap().as_deref(), Some("ann"));
        assert_eq!(name_in_entry(&entry, bob).unwrap().as_deref(), Some("bob"));
        assert_eq!(name_in_entry(&entry, other).unwrap(), None);
        assert_eq!(held_by_entry(&entry, &HashSet::from([bob, other])).unwrap(), [bob]);
        assert!(held_by_entry(&entry, &HashSet::new()).unwrap().is_empty());

        // The value of the file would read as the children of a directory.
        let file = file_entry(Some(AKey::ROOT), entry_split(&entry).unwrap().1);
        assert_eq!(name_in_entry(&file, ann).unwrap(), None);
        assert!(held_by_entry(&file, &HashSet::from([ann])).unwrap().is_empty());
    }

    #[test]
    fn the_name_that_cannot_be_read_fails_where_it_is_asked_for_alone() {
        let [ann, bob] = [(); 2].map(|()| AKey::generate());

        // The names end the entry: that of `bob` is no text any more.
        let mut entry = directory(&[("ann", ann), ("bob", bob)]);
        *entry.last_mut().unwrap() = 0xFF;

        assert_eq!(name_in_entry(&entry, ann).unwrap().as_deref(), Some("ann"));
        assert_matches!(name_in_entry(&entry, bob), Err(AdbError::Corrupt(_)));
        assert_matches!(held_by_entry(&entry, &HashSet::from([bob])), Err(AdbError::Corrupt(_)));

        for entry in [&[][..], &[42]] {
            assert_matches!(name_in_entry(entry, ann), Err(AdbError::Corrupt(_)));
            assert_matches!(held_by_entry(entry, &HashSet::new()), Err(AdbError::Corrupt(_)));
        }
    }

    #[test]
    fn a_table_tells_its_directories_and_leaves_out_what_it_cannot_read() {
        let db = Database::builder().create_with_backend(InMemoryBackend::new()).unwrap();
        let txn = db.begin_write().unwrap();
        let mut table = txn.open_table(data_def("t")).unwrap();

        let [dir, file, unknown] = [(); 3].map(|()| AKey::generate());
        for (akey, entry) in [
            (AKey::ROOT, directory(&[("dir", dir), ("file", file)])),
            (dir, directory(&[])),
            (file, file_entry(Some(AKey::ROOT), &[])),
            (unknown, vec![42]),
        ] {
            table.insert(u128::from(akey), entry.as_slice()).unwrap();
        }

        assert_eq!(directories_of(&table).unwrap(), HashSet::from([AKey::ROOT, dir]));
    }
}
