//! Secondary indexes.
//!
//! An index is described by an [`IndexDef`] — a name, a path pattern selecting the
//! indexed entities, one or more sort columns ([`IndexColumn`], each with a [`Direction`]) and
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
//! A table refuses to create an index with an alias that its column would never read,
//! such as one given twice, or one below a path that the column reads before it (see [`IndexColumn`]).
//!
//! ArborDb 1.0.0 cannot read such a column: a database that registers an index with one
//! records that it requires the `index-column-aliases` feature, so that release refuses to open it
//! ([`FeatureRequired`](crate::AdbError::FeatureRequired)).
//!
//! # Defaults
//!
//! A column reads what the value stores, never the `default` that a derived type gives a field the value misses:
//! a value stored before the field existed, or whose field `skip_store_if` left out,
//! loads with the default, but is indexed under `Null` (see below).
//! A query for the default misses it: query `Null` as well to find every value that loads with the default.
//! A unique index never takes it for a duplicate of the default, so that it may hold several values that load alike.
//! A `load` followed by a `store` writes the default, unless `skip_store_if` leaves it out:
//! the value then moves from `Null` to the default, and a unique index refuses the store where another value holds it.
//!
//! # Uniqueness and `Null`
//!
//! A column that is missing, at its path and at each of its aliases, holds `None`, or is not a scalar leaf,
//! reads as `Null`: `#[derive(AData)]` refuses a column on a field whose type is never stored as a scalar
//! other than `Null` (see [`AIndexed`]).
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
//!
//! # Permissions
//!
//! Under `permissions`, an index spans the values of every owner, whatever their rights,
//! so only the master user and the members of the master group register or drop one:
//! [`Table::create_index`](crate::Table::create_index), [`Table::ensure_index`](crate::Table::ensure_index)
//! and [`Table::delete_index`](crate::Table::delete_index), and their counterparts for the indexes a type declares,
//! fail with [`PermissionDenied`](crate::AdbError::PermissionDenied) for any other user,
//! where they would register or drop an index, and change nothing.
//! A call that changes no index, such as the creation of an index registered already, succeeds for any user,
//! so that an application may create or ensure its indexes at each start, whoever it authenticates as.
//! The guest of a protected database, which is read-only, is refused each of them, even where it changes nothing.
//!
//! A query skips the entities its principal may not read, yet a unique index judges every entity its pattern matches,
//! whoever may read it: a write that it refuses ([`UniqueViolation`](crate::AdbError::UniqueViolation))
//! tells the writer that another entity holds those values.
//! A unique index whose pattern spans entities that a user may write, and entities that it may not read,
//! thus tells that user, one write at a time, which values the latter hold:
//! register a unique index only where every user that may write an entity of its pattern may read all of them.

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

pub(crate) use self::{id::IndexId, indexed::declared_indexes, journal::IndexJournal, pattern::Pattern};

pub use self::{
    definitions::{Direction, IndexColumn, IndexDef, Nulls},
    indexed::AIndexed,
};
