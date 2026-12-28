//! [`Format2`] — the format of the databases that this release creates.

use super::Format;
use crate::AKey;

/// The format of the databases that this release creates: each entry records the parent of its a-node.
#[derive(Debug)]
pub(super) struct Format2;

impl Format for Format2 {
    fn recorded_parent(&self, parent: AKey) -> Option<AKey> {
        Some(parent)
    }
}
