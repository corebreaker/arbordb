//! [`Settings`]: what an application chooses about a database when it creates or opens it.

use crate::{cache::BlobCacheLimits, codec::DEFAULT_MAX_DEPTH};

/// What an application chooses about a database, through [`ArborDbBuilder`](crate::ArborDbBuilder),
/// each time it creates or opens it: the file records none of it.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Settings {
    /// How much each table's blob cache keeps.
    pub(super) blob_cache: BlobCacheLimits,
    /// How many steps below the root of its value a vnode stands at most.
    /// It bounds the stack that a store or a load takes: a file that recorded it would set, wherever it comes from,
    /// how much of a stack its reader needs.
    pub(super) max_depth:  u32,
}

impl Default for Settings {
    /// The settings that a database has where the application chooses none.
    fn default() -> Self {
        Self {
            blob_cache: BlobCacheLimits::default(),
            max_depth:  DEFAULT_MAX_DEPTH,
        }
    }
}
