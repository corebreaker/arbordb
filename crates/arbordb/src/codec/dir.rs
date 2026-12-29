//! The directory blob format: a name-sorted `Name → AKey` map of a directory's
//! children, navigated zero-copy by binary search — the filesystem-level mirror
//! of the value codec's object vnode.
//!
//! Layout: a `count` (`u32`), then that many fixed-width entries
//! `(name offset, name length, child key)`, then the name bytes. Entries are kept
//! in name order (a [`BTreeMap`] supplies that), so a child is found without
//! decoding the whole map.

use std::collections::BTreeMap;

use smol_str::SmolStr;

use super::{
    bounds::Unread,
    put_u32,
    read::{find, read_table, walk_name},
};

use crate::{error::AdbResult, AKey};

/// An entry of a directory's table: name offset (`u32`) + name length (`u32`) + child key (16).
type Entry = [u8; 4 + 4 + 16];

/// Serialises a directory's `Name → AKey` children into a blob. Names are held as
/// [`SmolStr`], which stores a short child name (the common case) inline, so building
/// a directory's child-map allocates nothing per name.
pub(crate) fn encode_dir(children: &BTreeMap<SmolStr, AKey>) -> Vec<u8> {
    let count = children.len();
    let names_start = 4 + count * size_of::<Entry>();

    let mut out = Vec::with_capacity(names_start);
    let mut names = Vec::new();
    put_u32(&mut out, count as u32);
    for (name, akey) in children {
        // `BTreeMap` iterates in name order, so the entry table is name-sorted.
        let name_off = (names_start + names.len()) as u32;
        put_u32(&mut out, name_off);
        put_u32(&mut out, name.len() as u32);
        out.extend_from_slice(&akey.into_bytes());
        names.extend_from_slice(name.as_bytes());
    }

    out.extend_from_slice(&names);

    out
}

/// A validated, zero-copy view over a directory blob.
pub(crate) struct ArchivedDir<'a> {
    /// The borrowed directory blob.
    blob:  &'a [u8],
    /// The entries of its table, one per child, in name order.
    table: &'a [Entry],
}

impl<'a> ArchivedDir<'a> {
    /// Wraps `blob`, checking only that it holds as many entries as its `count` header announces;
    /// the names are bounds-checked as they are read.
    pub(crate) fn new(blob: &'a [u8]) -> AdbResult<Self> {
        Ok(Self {
            blob,
            table: read_table(blob, 0)?,
        })
    }

    /// The number of children.
    pub(crate) fn len(&self) -> usize {
        self.table.len()
    }

    /// The child key named `name`, found by binary search over the entry table.
    pub(crate) fn get(&self, name: &str) -> AdbResult<Option<AKey>> {
        Ok(find(self.blob, self.table, name)?.map(child))
    }

    /// Every `(child name, child key)`, in name order.
    pub(crate) fn entries(&self) -> AdbResult<Vec<(&'a str, AKey)>> {
        let unread = Unread::new(self.blob.len());

        let mut out = Vec::with_capacity(self.len());
        for entry in self.table {
            out.push((walk_name(self.blob, entry, &unread)?, child(entry)));
        }

        Ok(out)
    }

    /// Those of its [`entries`](Self::entries) whose child `takes` takes: the names of the others are left unread.
    pub(crate) fn entries_of(&self, takes: impl Fn(AKey) -> bool) -> impl Iterator<Item = AdbResult<(&'a str, AKey)>> {
        let unread = Unread::new(self.blob.len());

        self.table
            .iter()
            .filter(move |entry| takes(child(entry)))
            .map(move |entry| Ok((walk_name(self.blob, entry, &unread)?, child(entry))))
    }
}

/// The child key that `entry` holds, after the offset and the length of a name.
fn child(entry: &Entry) -> AKey {
    let [_, _, _, _, _, _, _, _, akey @ ..] = *entry;

    AKey::from_bytes(akey)
}

#[cfg(test)]
mod tests {
    use std::assert_matches;

    use super::*;
    use crate::{codec::flipped, error::AdbError};

    fn dir(pairs: &[(&str, u128)]) -> BTreeMap<SmolStr, AKey> {
        pairs.iter().map(|(n, k)| (SmolStr::from(*n), AKey::from(*k))).collect()
    }

    #[test]
    fn get_finds_children_and_misses() {
        let children = dir(&[("alice", 1), ("bob", 2), ("carol", 3)]);
        let blob = encode_dir(&children);
        let view = ArchivedDir::new(&blob).unwrap();

        assert_eq!(view.len(), 3);
        assert_eq!(view.get("alice").unwrap(), Some(AKey::from(1)));
        assert_eq!(view.get("bob").unwrap(), Some(AKey::from(2)));
        assert_eq!(view.get("carol").unwrap(), Some(AKey::from(3)));
        assert_eq!(view.get("dave").unwrap(), None);
        assert_eq!(view.get("").unwrap(), None);
    }

    #[test]
    fn entries_come_back_name_sorted() {
        let children = dir(&[("zoe", 9), ("amy", 1), ("mia", 5)]);
        let blob = encode_dir(&children);
        let view = ArchivedDir::new(&blob).unwrap();

        let names: Vec<&str> = view.entries().unwrap().into_iter().map(|(n, _)| n).collect();
        assert_eq!(names, vec!["amy", "mia", "zoe"]);
    }

    #[test]
    fn the_entries_of_some_children_leave_the_names_of_the_others_unread() {
        let mut blob = encode_dir(&dir(&[("amy", 1), ("mia", 5), ("zoe", 9)]));

        // The names end the blob: that of `zoe` is no text any more.
        *blob.last_mut().unwrap() = 0xFF;
        let view = ArchivedDir::new(&blob).unwrap();

        let of = |akeys: &[u128]| {
            view.entries_of(|akey| akeys.contains(&u128::from(akey)))
                .collect::<AdbResult<Vec<_>>>()
        };
        assert_eq!(of(&[1, 5]).unwrap(), [("amy", AKey::from(1)), ("mia", AKey::from(5))]);
        assert_eq!(of(&[5, 7]).unwrap(), [("mia", AKey::from(5))]);
        assert_eq!(of(&[]).unwrap(), []);

        assert_matches!(of(&[1, 9]), Err(AdbError::Corrupt(_)));
        assert_matches!(view.entries(), Err(AdbError::Corrupt(_)));
    }

    #[test]
    fn an_empty_dir_roundtrips() {
        let blob = encode_dir(&BTreeMap::new());
        let view = ArchivedDir::new(&blob).unwrap();

        assert_eq!(view.len(), 0);
        assert_eq!(view.get("anything").unwrap(), None);
        assert!(view.entries().unwrap().is_empty());
    }

    #[test]
    fn a_count_that_the_blob_has_no_room_for_is_corrupt() {
        let sound = encode_dir(&dir(&[("alice", 1), ("bob", 2)]));

        for count in [3, u32::MAX] {
            let mut blob = sound.clone();
            blob[..4].copy_from_slice(&count.to_be_bytes());

            assert_matches!(ArchivedDir::new(&blob).map(drop), Err(AdbError::Corrupt(_)), "{count}");
        }
    }

    #[test]
    fn children_that_share_the_bytes_of_their_names_are_corrupt() {
        let children = |blob: &[u8]| ArchivedDir::new(blob).unwrap().entries().map(|children| children.len());

        let long = "a".repeat(1_000);
        let mut blob = encode_dir(&dir(&[(&long, 1), ("b", 2), ("c", 3)]));
        assert_eq!(children(&blob).unwrap(), 3);

        // Each entry begins with the offset and the length of its name: here, those of the first one.
        for entry in 1..3 {
            blob.copy_within(4..12, 4 + entry * size_of::<Entry>());
        }

        let shared = children(&blob);
        assert_matches!(shared, Err(AdbError::Corrupt(_)));
    }

    #[test]
    fn a_read_ends_whichever_bit_of_a_directory_flips() {
        let blob = encode_dir(&dir(&[("alice", 1), ("bob", 2)]));

        for blob in flipped(&blob) {
            let children = ArchivedDir::new(&blob).and_then(|view| {
                view.get("alice")?;
                view.entries().map(|children| children.len())
            });

            assert_matches!(children, Ok(0..=2) | Err(AdbError::Corrupt(_)));
        }
    }
}
