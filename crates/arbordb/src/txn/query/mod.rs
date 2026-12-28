//! The secondary-index query.
//!
//! [`ReadTxn::query`](super::ReadTxn::query) returns an [`IndexQuery`], which finds
//! an exact or **prefix** match against an index. A query carries a **prefix** of column values
//! (in the index's column order — fewer than the index has columns is a prefix match, an empty
//! prefix matches every indexed entity, more is an [`IndexArity`] error), a **range** of the column
//! that follows them (which bounds nothing by default), a **direction** (index order by default,
//! honoring each column's ASC/DESC, or reversed), an optional **limit** on what it finds,
//! and an optional subtree **scope**.
//!
//! It then runs in one of five ways ([`Search`](search::Search)), which find the same entities:
//! it recomposes each as a `T: AData` ([`run`](IndexQuery::run)), or loads none of them,
//! and returns their keys ([`run_keys`](IndexQuery::run_keys)), their paths ([`run_paths`](IndexQuery::run_paths)),
//! both beside the values of their columns ([`run_entries`](IndexQuery::run_entries), as [`FoundEntry`]s),
//! or how many they are ([`count`](IndexQuery::count)).
//!
//! [`IndexArity`]: crate::AdbError::IndexArity

mod builder;
mod found_entry;
mod search;

pub(crate) use self::builder::QueryTxn;
pub use self::{builder::IndexQuery, found_entry::FoundEntry};
