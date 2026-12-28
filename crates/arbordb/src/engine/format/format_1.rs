//! [`Format1`] — the format of the databases that ArborDb 1.0.0 created.

use super::Format;
use crate::AKey;

/// The format of the databases that ArborDb 1.0.0 created: no entry records the parent of its a-node.
#[derive(Debug)]
pub(super) struct Format1;

impl Format for Format1 {
    fn recorded_parent(&self, _parent: AKey) -> Option<AKey> {
        None
    }
}
