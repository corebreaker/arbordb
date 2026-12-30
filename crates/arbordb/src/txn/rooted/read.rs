//! [`RootedRead`] — a read view that prefixes every access path with a fixed root
//! before forwarding to the underlying [`ReadTxn`], including index queries scoped
//! to the root's subtree.

use super::{
    super::{query::QueryTxn, IndexQuery, ReadTxn},
    InView,
};
use crate::{
    data::{AData, AValue, ARef, Scalar},
    error::AdbResult,
    entry::{Entry, EntryKind},
    export::{JsonExporter, YamlExporter},
    path::{APath, IntoArborPath, IntoLocation, IntoValuePath},
    AKey,
    FKey,
    Value,
};

#[cfg(feature = "permissions")]
use crate::acl::{AclClass, Rights};

#[cfg(feature = "entry-timestamps")]
use crate::inode::NodeTimestamps;

/// A [`ReadTxn`] whose access paths are relative to a fixed root, those that start with a `/` included.
///
/// By a [key](AKey) or a [link](FKey), it finds what stands at its root, or below it, and nothing else:
/// a link to another table leads to nothing there.
/// So each of its reads by either looks for the directories that lead to the a-node,
/// as [`path_of`](Self::path_of) does.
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

    /// The key of the file or the directory at `path` (relative to the root), or `None` if nothing is there.
    pub fn key_of(&self, path: impl IntoArborPath) -> AdbResult<Option<AKey>> {
        self.txn.key_of(self.root.join(&path.into_arbor_path()?))
    }

    /// The path, relative to the root, of the file or the directory at `location`, a key or a link most often,
    /// or `None` if nothing is there, at or under the root.
    /// Errors for a link to another table, as [that of the transaction](ReadTxn::path_of) does.
    pub fn path_of(&self, location: impl IntoLocation) -> AdbResult<Option<APath>> {
        self.txn.path_in(&self.root, location)
    }

    /// The link to the value of the file at `location` (relative to the root), or `None` if nothing is there.
    ///
    /// The transaction alone [follows](ReadTxn::follow) it, since a link may lead out of the view.
    pub fn link<T>(&self, location: impl IntoLocation) -> AdbResult<Option<FKey<T>>> {
        self.txn.link(self.located(location))
    }

    /// Loads a typed value from the file at `location` (relative to the root).
    pub fn load<T: AData>(&self, location: impl IntoLocation) -> AdbResult<Option<T>> {
        self.txn.load(self.located(location))
    }

    /// Loads the dynamic [`Value`] at `location` (relative to the root).
    pub fn load_value(&self, location: impl IntoLocation) -> AdbResult<Option<Value>> {
        self.txn.load_value(self.located(location))
    }

    /// Loads a [`serde::de::DeserializeOwned`] value at `location` (relative to the root).
    #[cfg(feature = "serde")]
    pub fn load_serde_value<T: serde::de::DeserializeOwned>(
        &self,
        location: impl IntoLocation,
    ) -> AdbResult<Option<T>> {
        self.txn.load_serde_value(self.located(location))
    }

    /// Opens a read accessor over the file at `location` (relative to the root).
    pub fn fetch<A: ARef<'static>>(&self, location: impl IntoLocation) -> AdbResult<Option<A>> {
        self.txn.fetch(self.located(location))
    }

    /// Reads the scalar at `at` inside the file at `location` (relative to the root).
    pub fn get(&self, location: impl IntoLocation, at: impl IntoValuePath) -> AdbResult<Option<Scalar>> {
        self.txn.get(self.located(location), at)
    }

    /// Reads a typed scalar at `at` inside the file at `location` (relative to the root).
    pub fn get_as<V: AValue>(&self, location: impl IntoLocation, at: impl IntoValuePath) -> AdbResult<Option<V>> {
        self.txn.get_as(self.located(location), at)
    }

    /// The kind of a-node at `location` (relative to the root), if any.
    pub fn kind(&self, location: impl IntoLocation) -> AdbResult<Option<EntryKind>> {
        self.txn.kind(self.located(location))
    }

    /// Whether an a-node exists at `location` (relative to the root).
    pub fn exists(&self, location: impl IntoLocation) -> AdbResult<bool> {
        self.txn.exists(self.located(location))
    }

    /// Lists the direct children of the directory at `location` (relative to the root).
    pub fn ls(&self, location: impl IntoLocation) -> AdbResult<Vec<Entry>> {
        self.txn.ls(self.located(location))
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

    /// The created / modified / accessed timestamps of the a-node at `location`
    /// (relative to the root), or `None` if it is absent or has no recorded metadata.
    #[cfg(feature = "entry-timestamps")]
    pub fn times(&self, location: impl IntoLocation) -> AdbResult<Option<NodeTimestamps>> {
        self.txn.times(self.located(location))
    }

    /// The [`Rights`] the a-node at `location` (relative to the root) grants `class`.
    #[cfg(feature = "permissions")]
    pub fn get_acl(&self, location: impl IntoLocation, class: AclClass) -> AdbResult<Rights> {
        self.txn.get_acl(self.located(location), class)
    }

    /// The name of the owner of the a-node at `location` (relative to the root), or
    /// `None` if it is absent or has no ACL.
    #[cfg(feature = "permissions")]
    pub fn owner(&self, location: impl IntoLocation) -> AdbResult<Option<String>> {
        self.txn.owner(self.located(location))
    }

    /// The names of the groups the a-node at `location` (relative to the root) belongs
    /// to, sorted.
    #[cfg(feature = "permissions")]
    pub fn groups(&self, location: impl IntoLocation) -> AdbResult<Vec<String>> {
        self.txn.groups(self.located(location))
    }

    /// Where the transaction finds what this view finds at `location`: at a path relative to its root,
    /// or where a key or a link leads, unless that is out of the view.
    fn located<L: IntoLocation>(&self, location: L) -> InView<'_, L> {
        InView::new(location, &self.root)
    }
}

impl<P: IntoLocation> JsonExporter<P> for RootedRead<'_> {
    /// Exports the value stored at `path` (relative to the root) as JSON.
    fn export_to_json(&self, path: P, indent: Option<usize>) -> AdbResult<String> {
        self.txn.export_to_json(self.located(path), indent)
    }
}

impl<P: IntoLocation> YamlExporter<P> for RootedRead<'_> {
    /// Exports the value stored at `path` (relative to the root) as YAML.
    fn export_to_yaml(&self, path: P) -> AdbResult<String> {
        self.txn.export_to_yaml(self.located(path))
    }
}
