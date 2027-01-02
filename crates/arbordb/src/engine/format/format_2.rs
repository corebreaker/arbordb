//! [`Format2`] — the format of the databases that this release creates.

use std::collections::HashSet;

use redb::Table;

use super::Format;
use crate::{
    codec::Layout,
    engine::{platform, Directories, EntryBytes, EntryKind},
    error::{AdbError, AdbResult},
    AKey,
};

/// The format of the databases that this release creates: each entry records the parent of its a-node,
/// the metadata record the platform, and the objects of a value share the names of their fields.
#[derive(Debug)]
pub(super) struct Format2;

impl Format for Format2 {
    fn recorded_parent(&self, parent: AKey) -> Option<AKey> {
        Some(parent)
    }

    fn value_layout(&self) -> Layout {
        Layout::V2
    }

    /// It goes up from the a-node, each entry telling the next one, and reads no more of them than their heads.
    fn way_to(&self, table: &dyn Directories, akey: AKey) -> AdbResult<Option<Vec<AKey>>> {
        let Some(mut head) = table.head(akey)? else {
            return Ok(None);
        };

        let mut way = Vec::new();
        let mut reached = HashSet::new();
        let mut below = akey;
        loop {
            let parent = head
                .parent
                .ok_or_else(|| AdbError::Corrupt(format!("the a-node {below} records no parent")))?;

            way.push(parent);
            if parent == AKey::ROOT {
                break;
            }

            // A corrupted entry may record a directory that stands below its a-node: the way up would never end.
            if !reached.insert(parent) {
                return Err(AdbError::Corrupt(format!("the a-node {parent} stands below itself")));
            }

            head = table
                .head(parent)?
                .filter(|head| head.kind == EntryKind::Dir)
                .ok_or_else(|| {
                    AdbError::Corrupt(format!(
                        "the a-node {below} records {parent} as its parent, no directory"
                    ))
                })?;
            below = parent;
        }

        way.reverse();

        Ok(Some(way))
    }

    fn record_platform(&self, meta: &mut Table<'_, &'static str, EntryBytes>) -> AdbResult<()> {
        platform::record(meta, usize::BITS)
    }
}
