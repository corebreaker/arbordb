//! [`Format1`] — the format of the databases that ArborDb 1.0.0 created.

use std::collections::HashMap;

use redb::Table;

use super::Format;
use crate::{
    codec::Layout,
    engine::{Directories, EntryBytes},
    error::{AdbError, AdbResult},
    AKey,
};

/// The format of the databases that ArborDb 1.0.0 created: no entry records the parent of its a-node,
/// nothing tells of the platform, and each value is written as ArborDb 1.0.0 reads it.
#[derive(Debug)]
pub(super) struct Format1;

impl Format for Format1 {
    fn recorded_parent(&self, _parent: AKey) -> Option<AKey> {
        None
    }

    fn value_layout(&self) -> Layout {
        Layout::V1
    }

    /// It looks for the a-node in each directory, from the root down, until it finds the one that holds it.
    /// Nothing tells which children of a directory are directories in turn, short of reading the entry of each:
    /// one pass over the table tells it of all of them, in the order in which the engine stores them.
    fn way_to(&self, table: &dyn Directories, akey: AKey) -> AdbResult<Option<Vec<AKey>>> {
        if table.head(akey)?.is_none() {
            return Ok(None);
        }

        let directories = table.directories()?;

        // The directories found so far, each with the one that holds it, and those of them left to look in.
        let mut parents = HashMap::from([(AKey::ROOT, AKey::ROOT)]);
        let mut left = vec![AKey::ROOT];
        while let Some(dir) = left.pop() {
            if table.name_in(dir, akey)?.is_some() {
                return Ok(Some(way_down_to(dir, &parents)));
            }

            for child in table.held_by(dir, &directories)? {
                // One name leads to each a-node of a sound table: another one may lead back above it, without end.
                if parents.insert(child, dir).is_some() {
                    return Err(AdbError::Corrupt(format!("several names lead to the a-node {child}")));
                }

                left.push(child);
            }
        }

        Err(AdbError::Corrupt(format!("no directory holds the a-node {akey}")))
    }

    fn record_platform(&self, _meta: &mut Table<'_, &'static str, EntryBytes>) -> AdbResult<()> {
        Ok(())
    }
}

/// The directories from the root to `dir`, that one included, of which `parents` tells the one that holds each.
fn way_down_to(dir: AKey, parents: &HashMap<AKey, AKey>) -> Vec<AKey> {
    let above = |dir: &AKey| (*dir != AKey::ROOT).then(|| parents[dir]);

    let mut way: Vec<AKey> = std::iter::successors(Some(dir), above).collect();
    way.reverse();

    way
}
