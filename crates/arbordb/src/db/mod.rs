//! The database handle and the database-wide shared state behind it.

mod builder;
mod database;
mod inner;

pub(crate) use inner::DbInner;

pub use self::{builder::ArborDbBuilder, database::ArborDb};
