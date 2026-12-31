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
//! A column that goes through a field to one of the struct that it holds (`columns(order.id)`, see [`AIndexed`])
//! takes those of both: with an `alias = "purchase"` on `order`, it reads `order/id`, `order`, then `purchase/id`.
//! The vnode at `order` ends the search even where it holds no `id`, and reads as `Null`,
//! since `load` never looks at an alias of a field that it finds at its name.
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
//! # Ranges and limits
//!
//! A query matches the first columns of an index by their values ([`prefixed`](crate::txn::IndexQuery::prefixed)),
//! and the next one by a range ([`range`](crate::txn::IndexQuery::range)).
//! Of the values that it finds, it takes as many as it is asked for ([`limit`](crate::txn::IndexQuery::limit)):
//! the first ones, or the last ones where it is [`reversed`](crate::txn::IndexQuery::reversed).
//!
//! ```
//! use std::collections::BTreeMap;
//!
//! use jiff::civil::{date, Date};
//!
//! use arbordb::{
//!     data::Scalar,
//!     index::{IndexColumn, IndexDef},
//!     path::VPath,
//!     ArborDb,
//! };
//!
//! # fn main() -> arbordb::AdbResult<()> {
//! let table = ArborDb::create_in_memory()?.open_table("album")?;
//! let columns = vec![IndexColumn::asc(VPath::parse("taken")?)];
//! table.create_index(&IndexDef::new(
//!     "by_day".into(),
//!     "photos/*".into(),
//!     columns,
//!     false,
//! ))?;
//!
//! let photo = |year, month, day| BTreeMap::from([("taken".to_string(), date(year, month, day))]);
//! let w = table.write()?;
//! w.store("photos/beach", &photo(2026, 7, 14))?;
//! w.store("photos/snow", &photo(2026, 1, 5))?;
//! w.store("photos/fog", &photo(2025, 11, 20))?;
//! w.store("photos/park", &photo(2026, 7, 2))?;
//! w.commit()?;
//!
//! type Photo = BTreeMap<String, Date>;
//! let r = table.read()?;
//! let by_day = || r.query("by_day");
//! let day = |year, month, day| Scalar::Date(date(year, month, day));
//!
//! // The photos of July 2026.
//! let july: Vec<Photo> = by_day().range(day(2026, 7, 1)..day(2026, 8, 1)).run()?;
//! assert_eq!(july, [photo(2026, 7, 2), photo(2026, 7, 14)]);
//!
//! // The three most recent ones.
//! let latest: Vec<Photo> = by_day().reversed().limit(3).run()?;
//! assert_eq!(
//!     latest,
//!     [photo(2026, 7, 14), photo(2026, 7, 2), photo(2026, 1, 5)]
//! );
//!
//! // Whether there is one before 2025: the query ends at the first that it finds.
//! assert_eq!(by_day().range(..day(2025, 1, 1)).limit(1).count()?, 0);
//! # Ok(())
//! # }
//! ```
//!
//! A range compares values, whatever the direction of its column, which orders the results alone.
//! It finds the scalars that have the type of its bounds, and no other, even on a side that it leaves open:
//! a value whose column reads as `Null` stands in no range, but in one that begins or ends at `Null`.
//! An address is of one type, whatever its version: a range goes from those of IPv4 on to those of IPv6.
//!
//! A query reads the entries of the index from one end of its range to the other,
//! or to the last value that its limit has it take, and loads the values that it finds alone.
//! So what it costs depends on how many these are, never on how many the index covers, nor on how large the others are.
//! It still goes over the entries of those that it leaves out on its way, such as the values out of its scope.
//!
//! An index that ArborDb 1.0.0 created is an exception, until it is repaired:
//! where a query needs the names that such an index does not hold (see [below](#queries-that-load-no-value)),
//! it looks for those of each value of its range first, whatever its limit.
//!
//! # Queries that load no value
//!
//! A query loads each value that it finds, whole ([`IndexQuery::run`](crate::txn::IndexQuery::run)).
//! Where that is more than what an application needs, four other ways to run it find the same values,
//! in the same order, and load none of them:
//!
//! - [`run_keys`](crate::txn::IndexQuery::run_keys) returns the key of each, by which any read finds the value again,
//!   in this transaction or in a later one, wherever it is moved meanwhile;
//! - [`run_paths`](crate::txn::IndexQuery::run_paths) returns the path of each, which any call of the transaction then
//!   takes: to read one field there, to move the value, or to remove it;
//! - [`run_entries`](crate::txn::IndexQuery::run_entries) returns the key and the path of each, with the scalar that
//!   each column of the index reads there ([`FoundEntry`](crate::txn::FoundEntry));
//! - [`count`](crate::txn::IndexQuery::count) returns how many they are.
//!
//! ```
//! use std::collections::BTreeMap;
//!
//! use arbordb::{
//!     data::Scalar,
//!     index::{IndexColumn, IndexDef},
//!     path::VPath,
//!     ArborDb,
//! };
//!
//! # fn main() -> arbordb::AdbResult<()> {
//! let table = ArborDb::create_in_memory()?.open_table("library")?;
//! let columns = vec![IndexColumn::asc(VPath::parse("author")?)];
//! table.create_index(&IndexDef::new(
//!     "by_author".into(),
//!     "books/*".into(),
//!     columns,
//!     false,
//! ))?;
//!
//! let w = table.write()?;
//! for (book, author) in [("nemo", "Verne"), ("hernani", "Hugo"), ("fogg", "Verne")] {
//!     let value = BTreeMap::from([("author".to_string(), author.to_string())]);
//!     w.store(format!("books/{book}"), &value)?;
//! }
//! w.commit()?;
//!
//! let r = table.read()?;
//! let [hugo, verne] = ["Hugo", "Verne"].map(|author| Scalar::Str(author.into()));
//! assert_eq!(r.query("by_author").prefixed(&[verne.clone()]).count()?, 2);
//!
//! let of_hugo = r.query("by_author").prefixed(&[hugo.clone()]).run_paths()?;
//! assert_eq!(of_hugo[0].to_string(), "books/hernani");
//! assert_eq!(r.get(&of_hugo[0], "author")?, Some(hugo.clone()));
//!
//! // The authors, each of them once: the entries come in the order of the index.
//! let entries = r.query("by_author").run_entries()?;
//! let mut authors: Vec<&Scalar> = entries.iter().flat_map(|entry| entry.columns()).collect();
//! authors.dedup();
//! assert_eq!(authors, [&hugo, &verne]);
//!
//! // A key still leads to its value once that one is moved, even where the index covers it no more.
//! let keys = r.query("by_author").prefixed(&[hugo.clone()]).run_keys()?;
//! let w = table.write()?;
//! w.mv("books/hernani", "plays/hernani")?;
//! assert_eq!(w.get(keys[0], "author")?, Some(hugo));
//! # Ok(())
//! # }
//! ```
//!
//! They answer from the index, whose entry for a value holds its key, its columns, and the names that lead to it:
//! what they cost depends on how many values they find, never on how large these are.
//! So they trust it: where the index is out of step with the data (see [below](#check-and-repair)),
//! they may find a value that is gone, which `run` leaves out.
//!
//! An index that ArborDb 1.0.0 created holds no such names, and answers every query all the same:
//! one that returns paths, or that has a scope ([`under`](crate::txn::IndexQuery::under), or a rooted view),
//! looks for its values down the directories that the pattern of the index matches,
//! which takes longer as these hold more of them.
//! On a protected database, so does every query of a principal other than the master user, `run` included,
//! since it checks whether the principal may reach each value,
//! and one that returns keys, whoever runs it, since it checks that a path leads to each (see [below](#permissions)).
//! [`Table::repair_index`](crate::Table::repair_index) writes the names into such an index,
//! and so does creating it again, once it is deleted.
//!
//! Each index that this release creates, or repairs, holds them. ArborDb 1.0.0 would not keep them right:
//! a database that holds such an index records that it requires the `index-entry-names` feature,
//! so that release refuses to open it ([`FeatureRequired`](crate::AdbError::FeatureRequired)).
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
//! A query finds the values that its principal may load at their paths alone, whichever way it runs:
//! it skips one that the principal may not read, or that stands below a directory that it may not go down.
//! Each value and each directory of a protected database carries a seal, but no entry of an index does.
//! So a query that returns keys or paths checks there that the path of each value leads to it,
//! through directories whose integrity it checks, and one that returns the columns reads them in the values,
//! whose integrity it checks as well: it takes longer as they are larger.
//! Whoever alters an entry without the key of the database may hide a value from the queries,
//! have them find it twice, or order it elsewhere,
//! but not have them return a key, a path or a scalar that is not there.
//!
//! Yet a unique index judges every entity its pattern matches, whoever may read it:
//! a write that it refuses ([`UniqueViolation`](crate::AdbError::UniqueViolation))
//! tells the writer that another entity holds those values.
//! A unique index whose pattern spans entities that a user may write, and entities that it may not read,
//! thus tells that user, one write at a time, which values the latter hold:
//! register a unique index only where every user that may write an entity of its pattern may read all of them.
//!
//! # Check and repair
//!
//! Each mutation keeps the indexes of its table in step with the data, but ArborDb 1.0 could leave them out of step:
//! a write that a unique index refused stayed in its transaction with no entry, for a commit to persist,
//! a directory that `mkdir` created had none, the next write of either could take the entry of another entity out,
//! the values of a removed user left theirs behind, and a write that began just as another thread registered
//! the first index of the database could miss that index: a value stored had no entry, one removed left its own.
//! This release does no such damage, but leaves in place the one that it finds.
//!
//! [`Table::check_index`](crate::Table::check_index) finds it out,
//! and [`Table::check_indexes`](crate::Table::check_indexes) does so for every index of a table.
//! Once upgraded, run it on each database that ArborDb 1.0 wrote, and wherever a query misses a value,
//! or a unique index refuses a key that no value seems to hold.
//! It compares the entries of an index with those that the data implies, one for each entity that its pattern selects,
//! and reports three kinds of findings ([`IndexReport`]):
//!
//! - An entity with no entry ([`missing`](IndexReport::missing)): queries on the index miss it, and a unique index may
//!   let another entity take its key.
//! - An entry that no entity implies ([`stale`](IndexReport::stale)): its entity is gone, or holds other values now, or
//!   stands at another path. Queries find such an entity where it no longer belongs, and a unique index refuses the key
//!   to every other one.
//! - A key that several entities hold under a unique index ([`shared`](IndexReport::shared)): the data breaks the rule
//!   of the index, which leads to one of them at most.
//!
//! [`Table::repair_index`](crate::Table::repair_index) brings the index in step with the data, in one transaction:
//! it gives each entity its entry, and takes out the stale ones.
//! It cannot tell which entity should keep a key that several hold:
//! it refuses such an index, and changes nothing ([`SharedKeys`](crate::AdbError::SharedKeys)).
//! Change these entities, or remove them, until one alone holds each key, then repair the index.
//!
//! ```
//! use arbordb::{AdbError, Table};
//!
//! /// Repairs every index of `table`, but those with a key that several entities hold.
//! fn repair(table: &Table) -> arbordb::AdbResult<()> {
//!     for found in table.check_indexes()? {
//!         if found.is_sound() {
//!             continue;
//!         }
//!
//!         match table.repair_index(found.index()) {
//!             Err(AdbError::SharedKeys {
//!                 report,
//!             }) => {
//!                 for key in report.shared() {
//!                     eprintln!("{}: {:?} hold one key", report.index(), key.entities());
//!                 }
//!             }
//!             repaired => drop(repaired?),
//!         }
//!     }
//!
//!     Ok(())
//! }
//! # let db = arbordb::ArborDb::create_in_memory().unwrap();
//! # repair(&db.open_table("users").unwrap()).unwrap();
//! ```
//!
//! ArborDb 1.0 wrote the entry of a unique index over a `Null` in a form of its own, which is no damage:
//! the check reports none, and the index serves it as any other until its entity is next written.
//! A repair writes it in the form of this release, for which the database then requires `unique-nulls-distinct`.
//! Nor is it damage that an index created by ArborDb 1.0 does not hold the names that lead to its values:
//! a repair writes them there, even where the check finds nothing (see [above](#queries-that-load-no-value)).
//!
//! Under `permissions`, only the master user and the members of the master group check or repair an index,
//! as they alone register and drop one: a report names entities whatever their owners, and their rights.

mod definitions;
mod id;
mod indexed;
mod journal;
mod key;
mod names;
mod ordered;
mod pattern;
mod physical;
mod row;
mod span;

pub(crate) mod check;
pub(crate) mod maintenance;
pub(crate) mod registry;
pub(crate) mod requirement;
pub(crate) mod scan;

pub(crate) use self::{
    id::IndexId,
    indexed::declared_indexes,
    journal::IndexJournal,
    names::Names,
    pattern::Pattern,
    row::Row,
    span::{ScalarRange, Span},
};

pub use self::{
    check::{IndexReport, SharedKey, StaleEntry},
    definitions::{Direction, IndexColumn, IndexDef, Nulls},
    indexed::AIndexed,
};
