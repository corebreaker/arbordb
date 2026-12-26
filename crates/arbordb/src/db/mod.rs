//! The database handle and the database-wide shared state behind it.

mod builder;
mod database;
mod inner;
mod settings;
mod snapshot;

pub(crate) use self::{inner::DbInner, settings::Settings, snapshot::Snapshot};

pub use self::{builder::ArborDbBuilder, database::ArborDb};
