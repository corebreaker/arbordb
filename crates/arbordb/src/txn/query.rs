//! The secondary-index query builder.
//!
//! [`ReadTxn::query`](super::ReadTxn::query) returns an [`IndexQuery`] that runs
//! an exact or **prefix** match against an index and recomposes each hit as a
//! `T: AData`. A query carries a **prefix** of column values (in the index's
//! column order — fewer than the index has columns is a prefix match, an empty
//! prefix matches every indexed entity, more is an [`IndexArity`] error), a
//! **direction** (index order by default, honoring each column's ASC/DESC, or
//! reversed), and an optional subtree **root** scope.
//!
//! [`IndexArity`]: crate::AdbError::IndexArity

use super::{
    grab::{self, Grab},
    ReadTxn,
    WriteTxn,
};

use crate::{
    data::{AData, Scalar},
    error::AdbResult,
    path::APath,
};

/// The transaction an [`IndexQuery`] runs against.
#[derive(Clone, Copy)]
pub(crate) enum QueryTxn<'t> {
    /// A read snapshot.
    Read(&'t ReadTxn),
    /// A write transaction, read over its own uncommitted state.
    Write(&'t WriteTxn),
}

/// A pending index query: an exact or prefix match against an index, optionally
/// reversed or subtree-scoped. Build it up, then [`run`](IndexQuery::run).
pub struct IndexQuery<'t> {
    /// The transaction the query runs against (a read or a write snapshot).
    txn:     QueryTxn<'t>,
    /// The name of the index to scan.
    index:   String,
    /// The leading column values to match (empty matches every entity).
    prefix:  Vec<Scalar>,
    /// Whether to return hits in reverse index order.
    reverse: bool,
    /// The subtree scope; only entities at or under it are kept.
    root:    APath,
}

impl<'t> IndexQuery<'t> {
    pub(crate) fn new(txn: QueryTxn<'t>, index: &str) -> Self {
        Self {
            txn,
            index: index.to_string(),
            prefix: Vec::new(),
            reverse: false,
            root: APath::root(),
        }
    }

    /// Matches entities whose leading columns equal `values` (in column order).
    /// Fewer values than the index has columns is a prefix match; the full set is
    /// an exact match; an empty prefix (the default) matches every indexed entity.
    pub fn prefixed(self, values: &[Scalar]) -> Self {
        Self {
            prefix: values.to_vec(),
            ..self
        }
    }

    /// Returns results in reverse index order instead of forward.
    pub fn reversed(self) -> Self {
        Self {
            reverse: true,
            ..self
        }
    }

    /// Keeps only entities at or under `root`.
    pub fn under(self, root: APath) -> Self {
        Self {
            root,
            ..self
        }
    }

    /// Runs the query, recomposing each matched entity as a `T`.
    ///
    /// Under `entry-timestamps`, it records the read of each value it recomposes as an access of its file,
    /// as a `load` does, and records none of an entity it skips: one out of its scope,
    /// a directory that the pattern of the index matches, or, under `permissions`, a file its principal may not read.
    pub fn run<T: AData>(self) -> AdbResult<Vec<T>> {
        // A writer's own state is opened here, for the span of the run alone,
        // so that the writer stays free to mutate between building the query and running it.
        match self.txn {
            QueryTxn::Read(txn) => self.run_over(txn),
            QueryTxn::Write(txn) => self.run_over(&txn.own_state()?),
        }
    }

    /// Runs the query over the read primitives `src` lends.
    fn run_over<T: AData>(&self, src: &dyn Grab) -> AdbResult<Vec<T>> {
        grab::execute_query(src, &self.index, &self.prefix, self.reverse, &self.root)
    }
}
