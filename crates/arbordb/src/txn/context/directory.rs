//! [`Directory`] — a directory as a write transaction holds it in memory.

use std::collections::BTreeMap;

use smol_str::SmolStr;

use crate::{
    codec::{encode_dir, ArchivedDir},
    engine::{dir_entry, entry_split, read_head, EntryKind},
    error::{AdbError, AdbResult},
    AKey,
};

/// What the entry of a directory holds, decoded for a write transaction to edit it.
///
/// A short child name (the common case) is stored inline by [`SmolStr`],
/// so seeding and mutating a buffered directory allocates nothing per name.
#[derive(Clone)]
pub(in crate::txn) struct Directory {
    /// The parent that its entry records, or `None` where the format of the database has it record none.
    pub(in crate::txn) parent:   Option<AKey>,
    /// Its children, by name.
    pub(in crate::txn) children: BTreeMap<SmolStr, AKey>,
}

impl Directory {
    /// A directory with no child yet, whose entry is to record `parent`.
    pub(super) fn empty(parent: Option<AKey>) -> Self {
        Self {
            parent,
            children: BTreeMap::new(),
        }
    }

    /// The directory whose `entry` this is. Errors on the entry of a file.
    pub(super) fn read(entry: &[u8]) -> AdbResult<Self> {
        let (kind, payload) = entry_split(entry)?;
        if kind != EntryKind::Dir {
            return Err(AdbError::CannotAccess(String::from(
                "a path component is a file, not a directory",
            )));
        }

        let children = ArchivedDir::new(payload)?
            .entries()?
            .into_iter()
            .map(|(name, child)| (SmolStr::from(name), child))
            .collect();

        Ok(Self {
            parent: read_head(entry)?.parent,
            children,
        })
    }

    /// The entry of the directory.
    pub(in crate::txn) fn entry(&self) -> Vec<u8> {
        dir_entry(self.parent, &encode_dir(&self.children))
    }
}

#[cfg(test)]
mod tests {
    use std::assert_matches;

    use super::*;
    use crate::engine::file_entry;

    #[test]
    fn a_directory_is_read_from_its_entry_and_never_from_that_of_a_file() {
        for parent in [None, Some(AKey::ROOT), Some(AKey::generate())] {
            let mut directory = Directory::empty(parent);
            directory.children.insert(SmolStr::from("ann"), AKey::generate());
            directory.children.insert(SmolStr::from("bob"), AKey::generate());

            let read = Directory::read(&directory.entry()).unwrap();
            assert_eq!(read.parent, parent);
            assert_eq!(read.children, directory.children);

            // The value of the file would read as the children of a directory.
            let file = file_entry(parent, &encode_dir(&directory.children));
            assert_matches!(Directory::read(&file).map(drop), Err(AdbError::CannotAccess(_)));
        }
    }
}
