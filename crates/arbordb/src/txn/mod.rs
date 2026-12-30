//! Opaque read and write transactions over a table.

mod context;
mod draft;
mod lock;
mod own_state;
mod query;
mod read;
mod rooted;
mod snapshot;
mod write;

pub(crate) mod grab;

pub(crate) use self::draft::Draft;
pub use self::{
    query::{FoundEntry, IndexQuery},
    read::ReadTxn,
    rooted::{RootedRead, RootedWrite},
    write::WriteTxn,
};

#[cfg(feature = "permissions")]
pub(crate) use self::write::reap_owned_in;
