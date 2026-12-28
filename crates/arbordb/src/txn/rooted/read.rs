//! [`RootedRead`] — a read view that prefixes every access path with a fixed root
//! before forwarding to the underlying [`ReadTxn`], including index queries scoped
//! to the root's subtree.

use super::super::{query::QueryTxn, IndexQuery, ReadTxn};
use crate::{
    data::{AData, AValue, ARef, Scalar},
    error::AdbResult,
    entry::{Entry, EntryKind},
    export::{JsonExporter, YamlExporter},
    path::{APath, IntoArborPath, IntoValuePath},
    Value,
};

#[cfg(feature = "permissions")]
use crate::acl::{AclClass, Rights};

#[cfg(feature = "entry-timestamps")]
use crate::inode::NodeTimestamps;

/// A [`ReadTxn`] whose access paths are relative to a fixed root, those that start with a `/` included.
pub struct RootedRead<'a> {
    /// The transaction every path is forwarded to.
    txn:  &'a ReadTxn,
    /// The fixed root prepended to each access path.
    root: APath,
}

impl<'a> RootedRead<'a> {
    pub(crate) fn new(txn: &'a ReadTxn, root: APath) -> Self {
        Self {
            txn,
            root,
        }
    }

    /// The root this view is anchored at.
    pub fn root(&self) -> &APath {
        &self.root
    }

    /// A further view, rooted at `sub` relative to this view's root.
    pub fn rooted(&self, sub: impl IntoArborPath) -> AdbResult<Self> {
        Ok(Self {
            txn:  self.txn,
            root: self.root.join(&sub.into_arbor_path()?),
        })
    }

    /// Loads a typed value from the file at `path` (relative to the root).
    pub fn load<T: AData>(&self, path: impl IntoArborPath) -> AdbResult<Option<T>> {
        self.txn.load(self.absolute(path)?)
    }

    /// Loads the dynamic [`Value`] at `path` (relative to the root).
    pub fn load_value(&self, path: impl IntoArborPath) -> AdbResult<Option<Value>> {
        self.txn.load_value(self.absolute(path)?)
    }

    /// Loads a [`serde::de::DeserializeOwned`] value at `path` (relative to the root).
    #[cfg(feature = "serde")]
    pub fn load_serde_value<T: serde::de::DeserializeOwned>(&self, path: impl IntoArborPath) -> AdbResult<Option<T>> {
        self.txn.load_serde_value(self.absolute(path)?)
    }

    /// Opens a read accessor over the file at `path` (relative to the root).
    pub fn fetch<A: ARef<'static>>(&self, path: impl IntoArborPath) -> AdbResult<Option<A>> {
        self.txn.fetch(self.absolute(path)?)
    }

    /// Reads the scalar at `at` inside the file at `path` (relative to the root).
    pub fn get(&self, path: impl IntoArborPath, at: impl IntoValuePath) -> AdbResult<Option<Scalar>> {
        self.txn.get(self.absolute(path)?, at)
    }

    /// Reads a typed scalar at `at` inside the file at `path` (relative to the root).
    pub fn get_as<V: AValue>(&self, path: impl IntoArborPath, at: impl IntoValuePath) -> AdbResult<Option<V>> {
        self.txn.get_as(self.absolute(path)?, at)
    }

    /// The kind of a-node at `path` (relative to the root), if any.
    pub fn kind(&self, path: impl IntoArborPath) -> AdbResult<Option<EntryKind>> {
        self.txn.kind(self.absolute(path)?)
    }

    /// Whether an a-node exists at `path` (relative to the root).
    pub fn exists(&self, path: impl IntoArborPath) -> AdbResult<bool> {
        self.txn.exists(self.absolute(path)?)
    }

    /// Lists the direct children of the directory at `path` (relative to the root).
    pub fn ls(&self, path: impl IntoArborPath) -> AdbResult<Vec<Entry>> {
        self.txn.ls(self.absolute(path)?)
    }

    /// Starts an [`IndexQuery`] scoped to this view's root: only entities at or
    /// under the root are kept. The scope that [`under`](IndexQuery::under) gives it is relative to the root,
    /// as are the paths that it returns.
    pub fn query(&self, index: &str) -> IndexQuery<'a> {
        IndexQuery::new(QueryTxn::Read(self.txn), index, self.root.clone())
    }

    /// Finds the entities an index points at, keeping only those at or under this
    /// view's root, each recomposed as a `T`.
    ///
    /// Under `entry-timestamps`, it records the read of each value it recomposes as an access of its file,
    /// as a `load` does, and records none of an entity it skips: one out of this view's root,
    /// a directory that the pattern of the index matches,
    /// or, under `permissions`, a file its principal may not read, or may not reach by its path.
    pub fn find<T: AData>(&self, index: &str, values: &[Scalar]) -> AdbResult<Vec<T>> {
        self.query(index).prefixed(values).run()
    }

    /// The created / modified / accessed timestamps of the a-node at `path`
    /// (relative to the root), or `None` if it is absent or has no recorded metadata.
    #[cfg(feature = "entry-timestamps")]
    pub fn times(&self, path: impl IntoArborPath) -> AdbResult<Option<NodeTimestamps>> {
        self.txn.times(self.absolute(path)?)
    }

    /// The [`Rights`] the a-node at `path` (relative to the root) grants `class`.
    #[cfg(feature = "permissions")]
    pub fn get_acl(&self, path: impl IntoArborPath, class: AclClass) -> AdbResult<Rights> {
        self.txn.get_acl(self.absolute(path)?, class)
    }

    /// The name of the owner of the a-node at `path` (relative to the root), or
    /// `None` if it is absent or has no ACL.
    #[cfg(feature = "permissions")]
    pub fn owner(&self, path: impl IntoArborPath) -> AdbResult<Option<String>> {
        self.txn.owner(self.absolute(path)?)
    }

    /// The names of the groups the a-node at `path` (relative to the root) belongs
    /// to, sorted.
    #[cfg(feature = "permissions")]
    pub fn groups(&self, path: impl IntoArborPath) -> AdbResult<Vec<String>> {
        self.txn.groups(self.absolute(path)?)
    }

    /// Resolves `path` against this view's root into an absolute access path.
    fn absolute(&self, path: impl IntoArborPath) -> AdbResult<APath> {
        Ok(self.root.join(&path.into_arbor_path()?))
    }
}

impl<P: IntoArborPath> JsonExporter<P> for RootedRead<'_> {
    /// Exports the value stored at `path` (relative to the root) as JSON.
    fn export_to_json(&self, path: P, indent: Option<usize>) -> AdbResult<String> {
        self.txn.export_to_json(self.absolute(path)?, indent)
    }
}

impl<P: IntoArborPath> YamlExporter<P> for RootedRead<'_> {
    /// Exports the value stored at `path` (relative to the root) as YAML.
    fn export_to_yaml(&self, path: P) -> AdbResult<String> {
        self.txn.export_to_yaml(self.absolute(path)?)
    }
}
