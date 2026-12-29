//! An arbor-node's stored value: a head, then a payload, the blob of a directory or that of a file's value.
//!
//! The head begins with a tag, the byte that tells whether the a-node is a directory or a file,
//! and whether the head goes on with the 16 bytes of the key of its parent, the directory that holds it.
//! It does in each entry of a database of format 2, and in none of format 1 (see [`Format`](super::Format)).
//! So an entry tells its own form, and a read takes both, whatever the format of the database.

use crate::{
    error::{AdbError, AdbResult},
    AKey,
};

mod tag {
    /// The tag of a directory whose entry records no parent.
    pub(super) const DIR: u8 = 0;
    /// The tag of a file whose entry records no parent.
    pub(super) const FILE: u8 = 1;
    /// The tag of a directory whose entry records its parent.
    pub(super) const DIR_IN_PARENT: u8 = 2;
    /// The tag of a file whose entry records its parent.
    pub(super) const FILE_IN_PARENT: u8 = 3;
}

/// The bytes that the tag takes.
const TAG_LEN: usize = 1;

/// The bytes that the key of the parent takes, in the head of an entry that records it.
const PARENT_LEN: usize = 16;

/// Whether an a-node is a directory or a file — the filesystem-level kind, distinct
/// from a value's [`NodeKind`](crate::NodeKind).
#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
pub enum EntryKind {
    /// A directory: a `Name → AKey` map of children.
    Dir,
    /// A file: a stored [`Value`](crate::Value).
    File,
}

/// One child in a directory listing: its name, its kind and its key.
///
/// Yielded by `ls` for each direct child of a directory, in name order.
#[derive(Clone, PartialEq, Eq, Debug, Hash)]
pub struct Entry {
    /// The child's name within its parent directory.
    name: String,
    /// Whether the child is a directory or a file.
    kind: EntryKind,
    /// The key of the child.
    key:  AKey,
}

impl Entry {
    /// The child `name` of a directory, with its `kind` and its `key`.
    pub fn new(name: String, kind: EntryKind, key: AKey) -> Self {
        Self {
            name,
            kind,
            key,
        }
    }

    /// The child's name within its parent directory.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// Whether the child is a directory or a file.
    pub fn kind(&self) -> EntryKind {
        self.kind
    }

    /// The key of the child, by which every read takes it, wherever it is moved meanwhile.
    pub fn key(&self) -> AKey {
        self.key
    }
}

/// What the head of an entry tells of its a-node, whose payload is left unread.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) struct Head {
    /// Whether the a-node is a directory or a file.
    pub(crate) kind:   EntryKind,
    /// The directory that holds the a-node, or `None` where the entry records none.
    pub(crate) parent: Option<AKey>,
}

/// Builds a directory entry from an encoded directory blob.
/// Its head records `parent`, the directory that holds the a-node, where the format of the database has it do so
/// ([`Format::recorded_parent`](super::Format::recorded_parent)).
pub(crate) fn dir_entry(parent: Option<AKey>, dir_blob: &[u8]) -> Vec<u8> {
    match parent {
        Some(parent) => [&[tag::DIR_IN_PARENT][..], parent.as_bytes(), dir_blob].concat(),
        None => [&[tag::DIR][..], dir_blob].concat(),
    }
}

/// Builds a file entry from an encoded value blob. Its head records `parent` as that of [`dir_entry`] does.
pub(crate) fn file_entry(parent: Option<AKey>, value_blob: &[u8]) -> Vec<u8> {
    match parent {
        Some(parent) => [&[tag::FILE_IN_PARENT][..], parent.as_bytes(), value_blob].concat(),
        None => [&[tag::FILE][..], value_blob].concat(),
    }
}

/// Builds the entry that holds `payload` in place of that of `entry`, under the same head.
pub(crate) fn with_payload(entry: &[u8], payload: &[u8]) -> AdbResult<Vec<u8>> {
    let (_, start) = entry_head(entry)?;

    Ok([&entry[..start], payload].concat())
}

/// Builds the entry that holds the payload of `entry`, for an a-node of the same kind in directory `parent`,
/// which its head records as that of [`dir_entry`] does.
pub(crate) fn with_parent(entry: &[u8], parent: Option<AKey>) -> AdbResult<Vec<u8>> {
    let (kind, payload) = entry_split(entry)?;

    Ok(match kind {
        EntryKind::Dir => dir_entry(parent, payload),
        EntryKind::File => file_entry(parent, payload),
    })
}

/// What the head of an entry tells: the kind of the a-node, and where the payload starts, right after the head.
pub(crate) fn entry_head(entry: &[u8]) -> AdbResult<(EntryKind, usize)> {
    let head = match entry.first() {
        Some(&tag::DIR) => (EntryKind::Dir, TAG_LEN),
        Some(&tag::FILE) => (EntryKind::File, TAG_LEN),
        Some(&tag::DIR_IN_PARENT) => (EntryKind::Dir, TAG_LEN + PARENT_LEN),
        Some(&tag::FILE_IN_PARENT) => (EntryKind::File, TAG_LEN + PARENT_LEN),
        _ => return Err(no_head(entry)),
    };

    if entry.len() < head.1 {
        return Err(no_head(entry));
    }

    Ok(head)
}

/// The refusal of an entry that begins with no head.
/// It stands in a function of its own, for the hot reads not to carry the making of the error.
#[cold]
fn no_head(entry: &[u8]) -> AdbError {
    AdbError::Corrupt(match entry.first() {
        None => String::from("empty a-node entry"),
        Some(..=tag::FILE_IN_PARENT) => String::from("an a-node entry that ends within its head"),
        Some(tag) => format!("unknown a-node entry tag {tag}"),
    })
}

/// The kind of an entry blob, read from its head alone. Use
/// [`entry_split`] instead when the payload is also needed.
pub(crate) fn get_entry_kind(entry: &[u8]) -> AdbResult<EntryKind> {
    Ok(entry_head(entry)?.0)
}

/// Splits an entry blob into its kind and payload (the directory or value blob).
pub(crate) fn entry_split(entry: &[u8]) -> AdbResult<(EntryKind, &[u8])> {
    let (kind, start) = entry_head(entry)?;

    Ok((kind, &entry[start..]))
}

/// All that the head of an entry tells: the kind of the a-node, and its parent, where it records it.
pub(crate) fn read_head(entry: &[u8]) -> AdbResult<Head> {
    let (kind, start) = entry_head(entry)?;

    Ok(Head {
        kind,
        parent: entry[TAG_LEN..start].first_chunk().copied().map(AKey::from_bytes),
    })
}

#[cfg(test)]
mod tests {
    use std::assert_matches;

    use super::*;

    #[test]
    fn entry_exposes_its_name_its_kind_and_its_key() {
        let key = AKey::generate();
        let entry = Entry::new(String::from("x"), EntryKind::File, key);

        assert_eq!(entry.name(), "x");
        assert_eq!(entry.kind(), EntryKind::File);
        assert_eq!(entry.key(), key);
    }

    /// Asserts that every reader of an entry refuses `entry` as corrupted.
    fn assert_refused(entry: &[u8]) {
        assert_matches!(entry_head(entry), Err(AdbError::Corrupt(_)));
        assert_matches!(get_entry_kind(entry), Err(AdbError::Corrupt(_)));
        assert_matches!(entry_split(entry), Err(AdbError::Corrupt(_)));
        assert_matches!(read_head(entry), Err(AdbError::Corrupt(_)));
        assert_matches!(with_payload(entry, &[]), Err(AdbError::Corrupt(_)));
        assert_matches!(with_parent(entry, None), Err(AdbError::Corrupt(_)));
    }

    #[test]
    fn an_empty_entry_or_an_unknown_tag_is_refused() {
        for entry in [&[][..], &[4], &[42, 1, 2]] {
            assert_refused(entry);
        }
    }

    #[test]
    fn an_entry_that_ends_within_its_head_is_refused() {
        for build in [dir_entry, file_entry] {
            let head = build(Some(AKey::generate()), &[]);

            for len in 0..head.len() {
                assert_refused(&head[..len]);
            }

            // One that ends with its head holds an empty payload.
            assert!(entry_split(&head).unwrap().1.is_empty());
        }
    }

    #[test]
    fn a_built_entry_tells_its_kind_its_parent_and_its_payload() {
        let parents = [None, Some(AKey::ROOT), Some(AKey::generate())];

        for parent in parents {
            for payload in [&[][..], &[9], &[1, 2, 3], &[7; 40]] {
                for (kind, build) in [
                    (EntryKind::Dir, dir_entry as fn(Option<AKey>, &[u8]) -> Vec<u8>),
                    (EntryKind::File, file_entry),
                ] {
                    let entry = build(parent, payload);

                    assert_eq!(get_entry_kind(&entry).unwrap(), kind);
                    assert_eq!(entry_split(&entry).unwrap(), (kind, payload));
                    assert_eq!(
                        read_head(&entry).unwrap(),
                        Head {
                            kind,
                            parent,
                        }
                    );

                    // Another payload under the same head, or the same one in another directory,
                    // makes the entry that is built from both.
                    assert_eq!(with_payload(&entry, &[5, 5]).unwrap(), build(parent, &[5, 5]));

                    for other in parents {
                        assert_eq!(with_parent(&entry, other).unwrap(), build(other, payload));
                    }
                }
            }
        }
    }

    #[test]
    fn an_entry_that_records_no_parent_is_the_one_that_arbordb_1_0_0_wrote() {
        assert_eq!(dir_entry(None, &[9, 9]), [0, 9, 9]);
        assert_eq!(file_entry(None, &[1, 2, 3]), [1, 1, 2, 3]);
    }

    #[test]
    fn an_entry_records_the_parent_between_the_tag_and_the_payload() {
        let parent = AKey::from_bytes([3; 16]);

        assert_eq!(dir_entry(Some(parent), &[9, 9]), [&[2][..], &[3; 16], &[9, 9]].concat());
        assert_eq!(
            file_entry(Some(parent), &[9, 9]),
            [&[3][..], &[3; 16], &[9, 9]].concat()
        );
    }
}
