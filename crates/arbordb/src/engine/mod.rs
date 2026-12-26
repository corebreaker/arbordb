//! The storage-engine boundary. Everything that knows the concrete key-value
//! engine (redb) lives here; nothing above this layer names a redb type.

mod blob;
mod database;
mod entry;
mod errors;
mod features;
mod functions;
mod reached;

pub(crate) use self::{
    blob::EntryBlob,
    database::EngineDb,
    entry::{dir_entry, file_entry, get_entry_kind, entry_split},
    functions::{bootstrap_metadata, child_of, data_def, fetch_entry_kind, open_existing, read_entry, EntryBytes},
    reached::Reached,
};

pub(crate) use self::{
    features::{list as required_features, require as require_feature},
    functions::{INDEX_TABLE, META_TABLE},
};

pub use self::entry::{Entry, EntryKind};
