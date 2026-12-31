//! The storage-engine boundary. Everything that knows the concrete key-value
//! engine (redb) lives here; nothing above this layer names a redb type.

mod blob;
mod database;
mod directories;
mod entry;
mod errors;
mod features;
mod format;
mod functions;
mod platform;
mod reached;

pub(crate) use self::{
    blob::EntryBlob,
    database::EngineDb,
    directories::{directories_of, held_by_entry, name_in_entry, Directories},
    entry::{
        dir_entry,
        entry_head,
        entry_split,
        file_entry,
        get_entry_kind,
        read_head,
        with_parent,
        with_payload,
        Head,
    },
    format::Format,
    functions::{
        bootstrap_metadata,
        child_of,
        data_def,
        fetch_entry_kind,
        open_existing,
        read_entry,
        with_entry,
        EntryBytes,
    },
    reached::Reached,
};

pub(crate) use self::{
    features::{list as required_features, require as require_feature},
    functions::{INDEX_TABLE, META_TABLE},
};

pub use self::entry::{Entry, EntryKind};
