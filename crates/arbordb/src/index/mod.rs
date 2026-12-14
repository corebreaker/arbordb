//! Secondary indexes.
//!
//! An index is described by an [`IndexDef`] — a name, a path pattern selecting the
//! indexed entities, sort columns ([`IndexColumn`], each with a [`Direction`]) and
//! an optional uniqueness constraint — built by hand or declared on a type with
//! `#[arbor(index(...))]` (see [`AIndexed`]). Creating one on a table
//! ([`Table::create_index`](crate::Table::create_index)) back-fills it, every later
//! mutation keeps it in sync, and a query
//! ([`ReadTxn::find`](crate::txn::ReadTxn::find)) scans it in key order.
//!
//! # Aliases
//!
//! A column reads the value at its path, else at the first of its aliases ([`IndexColumn::with_alias`])
//! where a vnode stands, as a derived type loads a field missing at its name from the first of its aliases present:
//! a column of an index that the type declares takes its field's aliases,
//! so that a value stored before the field was renamed is indexed under the value it loads with.
//!
//! ArborDb 1.0.0 cannot read such a column: a database that registers an index with one
//! records that it requires the `index-column-aliases` feature, so that release refuses to open it
//! ([`FeatureRequired`](crate::AdbError::FeatureRequired)).
//!
//! # Uniqueness and `Null`
//!
//! A column that is missing, at its path and at each of its aliases, holds `None`, or is not a scalar leaf,
//! reads as `Null`.
//! By default a unique index treats `Null`s as distinct, as SQL does: it rejects a
//! second entity only when both column tuples are equal and hold no `Null`. An
//! optional field can therefore carry a unique index, and one can be created over
//! values stored before its field existed; such entities are still indexed, under
//! `Null`. An index built with [`Nulls::NotDistinct`] (SQL's `NULLS NOT DISTINCT`)
//! compares a tuple holding a `Null` like any other instead.
//!
//! Neither is safe in the hands of ArborDb 1.0.0, whose unique indexes all compared
//! `Null`s as equal. A database whose unique index holds a distinct-`Null` entry
//! records that it requires the `unique-nulls-distinct` feature, since 1.0.0 would
//! leave that entry stale; one that registers an index built with
//! [`Nulls::NotDistinct`] records `unique-nulls-not-distinct`, since 1.0.0 would drop
//! that setting whenever it rewrote the index registry. Either way 1.0.0 refuses to
//! open the database ([`FeatureRequired`](crate::AdbError::FeatureRequired)).

mod definitions;
mod id;
mod indexed;
mod journal;
mod key;
mod ordered;
mod pattern;
mod physical;

pub(crate) mod maintenance;
pub(crate) mod registry;
pub(crate) mod requirement;
pub(crate) mod scan;

pub(crate) use self::{id::IndexId, journal::IndexJournal, pattern::Pattern};

pub use self::{
    definitions::{Direction, IndexColumn, IndexDef, Nulls},
    indexed::AIndexed,
};
