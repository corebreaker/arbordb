//! [`RootedWrite`] — a write view that prefixes every access path with a fixed root
//! before forwarding to the underlying [`WriteTxn`].

use super::super::{query::QueryTxn, IndexQuery, WriteTxn};
use crate::{
    data::{AData, AMut, ARef, AValue, Scalar},
    entry::{Entry, EntryKind},
    error::{AdbError, AdbResult},
    export::{JsonExporter, YamlExporter},
    path::{APath, IntoArborPath, IntoValuePath},
    Value,
};

#[cfg(feature = "permissions")]
use crate::acl::{AclClass, Rights};

#[cfg(feature = "entry-timestamps")]
use crate::inode::NodeTimestamps;

/// The refusal of a file stored at the view's root, as [`WriteTxn`] refuses one at the table's.
const STORE_AT_ROOT: &str = "cannot store a file at the root";

/// A [`WriteTxn`] whose access paths are relative to a fixed root, those that start with a `/` included.
///
/// The view's root is to it what the table's root is to its transaction:
/// the empty path addresses it, and a write that would replace, remove or relink it is refused,
/// with the error the transaction gives for the table's root.
/// Through a view, its whole subtree could otherwise be destroyed by one call,
/// and the view left with no root to resolve its paths under.
pub struct RootedWrite<'a> {
    /// The transaction every path is forwarded to.
    txn:  &'a WriteTxn,
    /// The fixed root prepended to each access path.
    root: APath,
}

impl<'a> RootedWrite<'a> {
    pub(crate) fn new(txn: &'a WriteTxn, root: APath) -> Self {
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

    /// Stores a typed value as a file at `path` (relative to the root). Errors if `path` is the view's root.
    pub fn store<T: AData>(&self, path: impl IntoArborPath, value: &T) -> AdbResult<()> {
        self.txn.store(self.below_root(path, STORE_AT_ROOT)?, value)
    }

    /// Stores a dynamic [`Value`] at `path` (relative to the root). Errors if `path` is the view's root.
    pub fn store_value(&self, path: impl IntoArborPath, value: &Value) -> AdbResult<()> {
        self.txn.store_value(self.below_root(path, STORE_AT_ROOT)?, value)
    }

    /// Stores any [`serde::Serialize`] value at `path` (relative to the root).
    /// Errors if `path` is the view's root.
    #[cfg(feature = "serde")]
    pub fn store_serde_value<T: serde::Serialize + ?Sized>(
        &self,
        path: impl IntoArborPath,
        value: &T,
    ) -> AdbResult<()> {
        self.txn.store_serde_value(self.below_root(path, STORE_AT_ROOT)?, value)
    }

    /// Creates the directory at `path` (relative to the root) and any ancestors.
    pub fn mkdir(&self, path: impl IntoArborPath) -> AdbResult<()> {
        self.txn.mkdir(self.absolute(path)?)
    }

    /// Removes the a-node at `path` (relative to the root). Reports if it existed.
    /// Errors if `path` is the view's root.
    pub fn rm(&self, path: impl IntoArborPath) -> AdbResult<bool> {
        self.txn.rm(self.below_root(path, "cannot remove the root")?)
    }

    /// Moves `src` to `dst` (both relative to the root), keeping its identity.
    /// Errors if `src` or `dst` is the view's root, or as [`WriteTxn::mv`] does.
    pub fn mv(&self, src: impl IntoArborPath, dst: impl IntoArborPath) -> AdbResult<()> {
        let src = self.below_root(src, "cannot move the root")?;
        let dst = self.below_root(dst, "cannot move onto the root")?;

        self.txn.mv(src, dst)
    }

    /// Deep-copies the subtree at `src` to `dst` (both relative to the root).
    /// Errors if `src` or `dst` is the view's root, or as [`WriteTxn::cp`] does.
    pub fn cp(&self, src: impl IntoArborPath, dst: impl IntoArborPath) -> AdbResult<()> {
        let src = self.below_root(src, "cannot copy the root")?;
        let dst = self.below_root(dst, "cannot copy onto the root")?;

        self.txn.cp(src, dst)
    }

    /// Opens a write accessor over the file at `path` (relative to the root).
    pub fn fetch_mut<A: AMut<'a>>(&self, path: impl IntoArborPath) -> AdbResult<Option<A>> {
        self.txn.fetch_mut(self.absolute(path)?)
    }

    /// Loads a typed value from the file at `path` (relative to the root), reading
    /// this transaction's own uncommitted state.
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

    /// Opens a read accessor over the file at `path` (relative to the root). For a
    /// *mutable* accessor use [`fetch_mut`](Self::fetch_mut).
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
        IndexQuery::new(QueryTxn::Write(self.txn), index, self.root.clone())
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

    /// Resolves `path` as [`absolute`](Self::absolute) does,
    /// but refuses the view's own root with `refusal`, as the transaction refuses the table's.
    fn below_root(&self, path: impl IntoArborPath, refusal: &str) -> AdbResult<APath> {
        let path = path.into_arbor_path()?;
        if path.is_root() {
            return Err(AdbError::CannotAccess(String::from(refusal)));
        }

        Ok(self.root.join(&path))
    }
}

impl<P: IntoArborPath> JsonExporter<P> for RootedWrite<'_> {
    /// Exports the value stored at `path` (relative to the root) as JSON.
    fn export_to_json(&self, path: P, indent: Option<usize>) -> AdbResult<String> {
        self.txn.export_to_json(self.absolute(path)?, indent)
    }
}

impl<P: IntoArborPath> YamlExporter<P> for RootedWrite<'_> {
    /// Exports the value stored at `path` (relative to the root) as YAML.
    fn export_to_yaml(&self, path: P) -> AdbResult<String> {
        self.txn.export_to_yaml(self.absolute(path)?)
    }
}
