//! [`FoundEntry`] — what an index query tells of an entity that it finds, with the values of its columns.

use crate::{data::Scalar, path::APath, AKey};

/// An entry of an index that a query found, by [`IndexQuery::run_entries`](crate::txn::IndexQuery::run_entries):
/// the key and the path of the entity to which it leads, and the values by which the index orders it.
#[derive(Clone, PartialEq, Debug)]
pub struct FoundEntry {
    /// The key of the entity.
    key:     AKey,
    /// The path of the entity, from the root of the view that the query was started from.
    path:    APath,
    /// The value of each column of the index there, in their order.
    columns: Vec<Scalar>,
}

impl FoundEntry {
    /// The entry of the entity `key`, which stands at `path`, and whose columns hold `columns`.
    pub(super) fn new(key: AKey, path: APath, columns: Vec<Scalar>) -> Self {
        Self {
            key,
            path,
            columns,
        }
    }

    /// The key of the entity, by which every read takes it, wherever it is moved meanwhile.
    pub fn key(&self) -> AKey {
        self.key
    }

    /// The path of the entity, where the query found it: from the root of the table,
    /// or from that of the [rooted view](crate::txn::RootedRead) that the query was started from.
    pub fn path(&self) -> &APath {
        &self.path
    }

    /// The value of each column of the index there, in their order: the scalar that the column reads in the entity,
    /// or `Null` where it finds none.
    pub fn columns(&self) -> &[Scalar] {
        &self.columns
    }

    /// The key, the path and the values of the columns, each of them owned.
    pub fn into_parts(self) -> (AKey, APath, Vec<Scalar>) {
        (self.key, self.path, self.columns)
    }
}
