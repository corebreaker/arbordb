//! [`Owned`] — a top-most a-node that a user owns, which the removal of the user reaps.

use crate::{path::APath, AKey};

use smol_str::SmolStr;

/// A top-most a-node that a user owns, which the removal of the user reaps with its whole subtree:
/// where it is linked, and its path, at which the indexes of its table take out the entries of what it holds.
pub(in crate::txn) struct Owned {
    /// The directory that links the a-node.
    pub(in crate::txn) parent: AKey,
    /// The name under which `parent` links the a-node.
    pub(in crate::txn) name:   SmolStr,
    /// The path of the a-node in its table.
    pub(in crate::txn) path:   APath,
}
