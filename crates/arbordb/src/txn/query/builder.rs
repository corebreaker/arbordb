//! [`IndexQuery`] — the builder of an index query, and the ways to run it.

use std::ops::{Bound, RangeBounds};

use super::{
    super::{ReadTxn, WriteTxn},
    found_entry::FoundEntry,
    search::Search,
};

use crate::{
    data::{AData, Scalar},
    error::AdbResult,
    index::ScalarRange,
    path::APath,
    AKey,
};

/// The transaction an [`IndexQuery`] runs against.
#[derive(Clone, Copy)]
pub(crate) enum QueryTxn<'t> {
    /// A read snapshot.
    Read(&'t ReadTxn),
    /// A write transaction, read over its own uncommitted state.
    Write(&'t WriteTxn),
}

/// A pending index query: an exact or prefix match against an index, or a range of its next column,
/// optionally reversed, limited in number, or subtree-scoped.
/// Build it up, then run it in one of these ways, which find the same entities:
///
/// - [`run`](Self::run) recomposes each of them as a typed value;
/// - [`run_keys`](Self::run_keys) returns their keys;
/// - [`run_paths`](Self::run_paths) returns their paths;
/// - [`run_entries`](Self::run_entries) returns both, each beside the values of the columns of the index;
/// - [`count`](Self::count) returns how many they are.
///
/// The last four load no value: they answer from the index, but for what a protected database has them verify.
/// The [module docs](crate::index#queries-that-load-no-value) tell when to prefer them.
pub struct IndexQuery<'t> {
    /// The transaction the query runs against (a read or a write snapshot).
    pub(super) txn:     QueryTxn<'t>,
    /// The name of the index to scan.
    pub(super) index:   String,
    /// The leading column values to match (empty matches every entity).
    pub(super) prefix:  Vec<Scalar>,
    /// The bounds of the column that follows those of the prefix, open on both sides where the query bounds none.
    pub(super) range:   ScalarRange,
    /// Whether to return hits in reverse index order.
    pub(super) reverse: bool,
    /// How many entities to find at most.
    pub(super) limit:   usize,
    /// The root of the view that the query was started from, or that of the table:
    /// its scope is relative to it, as are the paths that it returns.
    pub(super) view:    APath,
    /// The subtree scope; only entities at or under it are kept.
    pub(super) scope:   APath,
}

impl<'t> IndexQuery<'t> {
    /// A query against `index` that matches each of its entities at or under `view`, the root of the view it is
    /// started from, or that of the table.
    pub(crate) fn new(txn: QueryTxn<'t>, index: &str, view: APath) -> Self {
        Self {
            txn,
            index: index.to_string(),
            prefix: Vec::new(),
            range: (Bound::Unbounded, Bound::Unbounded),
            reverse: false,
            limit: usize::MAX,
            view,
            scope: APath::root(),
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

    /// Matches entities whose next column, the first one past those that [`prefixed`](Self::prefixed) matches,
    /// holds a scalar within `bounds`, in place of the range that an earlier call gave:
    /// `Scalar::I64(18)..Scalar::I64(30)`, or a pair of [`Bound`]s. `..`, the default, bounds nothing.
    ///
    /// It compares values, whatever the direction of the column, which orders the results alone.
    /// A range whose lower bound is above the upper one finds nothing.
    ///
    /// Its bounds have the type that the column stores, such as `Scalar::I64` for a field of type `i64`.
    /// It finds the scalars of that type, and no other, even on a side that it leaves open:
    /// `..Scalar::I64(18)` leaves out an entity whose column is missing, which reads as `Null`,
    /// and one whose column holds a `Scalar::I32`.
    /// An address is of one type, whatever its version, `IpAddr`, or `SocketAddr` with a port,
    /// which orders those of IPv4 first: `Scalar::Ipv4Addr(from)..` goes on through every address of IPv6.
    ///
    /// `Null` is below the scalars of every type, and a range that begins there goes through each type
    /// up to its other bound: `(Bound::Excluded(Scalar::Null), Bound::Unbounded)` finds every entity
    /// whose column does not read as `Null`.
    ///
    /// Floating-point numbers have their total order ([`f64::total_cmp`]): `-0.0` is below `0.0`,
    /// and a NaN stands past the infinity of its sign, where a side left open finds it too.
    ///
    /// The run fails with [`IndexArity`](crate::AdbError::IndexArity) where the prefix leaves no column to bound,
    /// and with [`TypeMismatch`](crate::AdbError::TypeMismatch) where the two bounds differ in type,
    /// unless one of them is `Null`.
    pub fn range(self, bounds: impl RangeBounds<Scalar>) -> Self {
        Self {
            range: (bounds.start_bound().cloned(), bounds.end_bound().cloned()),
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

    /// Finds at most `n` entities, the first ones in the order of the results,
    /// in place of the limit that an earlier call gave.
    /// Once [`reversed`](Self::reversed), they are the last ones of the index:
    /// the `n` most recent ones, where its first column is a date.
    ///
    /// It counts the entities that the query finds, and none that it leaves out: one out of its scope,
    /// a directory that the pattern of the index matches, or, under `permissions`,
    /// a file that its principal may not read, or may not reach by its path.
    /// The query ends with the last of them, and reads neither an entry of the index nor a value past it,
    /// but in an index that ArborDb 1.0 created (see the [module docs](crate::index#ranges-and-limits)).
    /// So does [`count`](Self::count), which tells with a limit of 1 whether there is any entity to find.
    pub fn limit(self, n: usize) -> Self {
        Self {
            limit: n,
            ..self
        }
    }

    /// Keeps only entities at or under `root`, in place of the scope that an earlier call gave.
    ///
    /// In a query started from a [rooted view](crate::txn::RootedRead), `root` is relative to the root of the view,
    /// as every path given to it is, and no entity out of the view is found, whatever `root` is.
    /// The `path_of` of the transaction, or of the view, tells the path of a directory known by its key.
    pub fn under(self, root: APath) -> Self {
        Self {
            scope: root,
            ..self
        }
    }

    /// Runs the query, recomposing each matched entity as a `T`.
    ///
    /// Under `entry-timestamps`, it records the read of each value it recomposes as an access of its file,
    /// as a `load` does, and records none of an entity it skips: one out of its scope,
    /// a directory that the pattern of the index matches, or, under `permissions`, a file its principal may not read,
    /// or may not reach by its path.
    pub fn run<T: AData>(self) -> AdbResult<Vec<T>> {
        self.search(|search| search.values())
    }

    /// Runs the query, returning the key of each matched entity, and loading none of them.
    ///
    /// The keys are those of the entities that [`run`](Self::run) recomposes, in the same order.
    /// Each read takes one in place of a path, in this transaction or in a later one,
    /// and finds the entity again wherever it is moved meanwhile.
    ///
    /// It takes them from the entries of the index, and so reads neither the values nor the directories.
    /// Those of an index that ArborDb 1.0 created tell the keys as well, but no path:
    /// where the query has a scope, it goes down the directories there, as [`run_paths`](Self::run_paths) does.
    /// Where an index is out of step with the data, it may return the key of an entity that is gone,
    /// by which a read finds nothing (see [`Table::check_index`](crate::Table::check_index)).
    ///
    /// Under `permissions`, on a protected database, it resolves the path of each entity as well,
    /// with the checks of [`run_paths`](Self::run_paths), and skips the same ones.
    ///
    /// Under `entry-timestamps`, it records no access: it reads the content of no entity.
    pub fn run_keys(self) -> AdbResult<Vec<AKey>> {
        self.search(|search| search.keys())
    }

    /// Runs the query, returning the path of each matched entity, and loading none of them.
    ///
    /// The paths are those of the entities that [`run`](Self::run) recomposes, in the same order.
    /// Each may be given to any call of the transaction, or of the view that the query was started from:
    /// in a [rooted view](crate::txn::RootedRead), they are relative to its root.
    ///
    /// It takes them from the entries of the index, and so reads neither the values nor the directories.
    /// Those of an index that ArborDb 1.0 created tell no path: it finds them down the directories
    /// that the pattern of the index matches, until the index is repaired
    /// ([`Table::repair_index`](crate::Table::repair_index)).
    /// Where an index is out of step with the data, it may return the path of an entity that is gone,
    /// which `run` leaves out (see [`Table::check_index`](crate::Table::check_index)).
    ///
    /// Under `permissions`, on a protected database, it resolves each path as a `load` does:
    /// it checks the integrity of each directory that leads to the entity, and skips an entity
    /// that its principal may not read, or may not reach by its path. It reads no value there either,
    /// so that it checks the integrity of none.
    ///
    /// Under `entry-timestamps`, it records no access: it reads the content of no entity.
    pub fn run_paths(self) -> AdbResult<Vec<APath>> {
        self.search(|search| search.paths())
    }

    /// Runs the query, returning the key and the path of each matched entity, as [`run_keys`](Self::run_keys)
    /// and [`run_paths`](Self::run_paths) do, with the value of each column of the index there, in their order.
    ///
    /// Each value is the scalar by which the index orders the entity: the one that its column reads there,
    /// at its path or at one of its aliases, or `Null` where it finds none (see the [module docs](crate::index)).
    /// It takes them from the index as well, and loads no value: collect the distinct values of a column so,
    /// or read a few fields of many large values, once they are columns of an index.
    ///
    /// Under `permissions`, on a protected database, it reads them in the value of each entity instead,
    /// whose integrity it checks, as [`run`](Self::run) does: the entries of an index carry no seal of their own.
    /// It decodes no more of the value than its columns.
    ///
    /// Under `entry-timestamps`, it records an access of the file of each entity that it returns,
    /// as a `get` of these scalars does.
    pub fn run_entries(self) -> AdbResult<Vec<FoundEntry>> {
        self.search(|search| search.entries())
    }

    /// Runs the query, returning how many entities it matches, and loading none of them:
    /// as many as [`run`](Self::run) recomposes, where the index is in step with the data that it covers.
    ///
    /// Where it is not, as a defect of ArborDb 1.0 may have left one, `run` skips an entity that is gone,
    /// which its entry still counts here (see [`Table::check_index`](crate::Table::check_index)).
    ///
    /// Under `permissions`, on a protected database, it skips an entity that its principal may not read,
    /// or may not reach by its path. The entries of an index carry no seal: it trusts them for the rest.
    ///
    /// Under `entry-timestamps`, it records no access: it reads the content of no entity.
    pub fn count(self) -> AdbResult<usize> {
        self.search(|search| search.count())
    }

    /// Has `run` run the query over the read primitives of its transaction.
    fn search<R>(&self, run: impl FnOnce(Search<'_>) -> AdbResult<R>) -> AdbResult<R> {
        // A writer's own state is opened here, for the span of the run alone,
        // so that the writer stays free to mutate between building the query and running it.
        match self.txn {
            QueryTxn::Read(txn) => run(Search::new(&txn.own_table(), self)?),
            QueryTxn::Write(txn) => run(Search::new(&txn.own_state()?, self)?),
        }
    }
}
