//! [`Refused`] — a vnode that cannot be written, and the path that leads to it from the root of its value.
//!
//! An [`encode_node`](crate::data::AData::encode_node) is given no path:
//! where it refuses to write its vnode, its error tells a path that starts at that vnode.
//! What holds the vnode knows the rest, one step each.
//! So [`NodeEncoder::refuse`](super::NodeEncoder::refuse) writes a leaf in its place, and the value goes on:
//! each container on the way up, as it ends, finds which of its children leads there, and adds that step to the path.
//! Once the root is written, the value is refused, with the whole path.
//! An `encode_node` that fails instead has its error passed on as it is:
//! that of a value nested too deep tells no path, and one written by hand answers for its own errors.
//!
//! To store the value again through `store`, which is given the path of each vnode, would tell it too.
//! But a crate would then build both for each type that it stores, and take up to half as long again to build.

use crate::{
    error::AdbError,
    path::{Segment, VPath},
};

/// A vnode that cannot be written, and the path to it from the last container to end among those that hold it.
pub(super) struct Refused {
    /// Why it cannot be written: the path that the error tells starts at the vnode.
    error:  AdbError,
    /// The offset of that container, or of the leaf in place of the vnode as long as none has ended.
    holder: u32,
    /// The steps from there to the vnode, the last one first.
    steps:  Vec<Segment>,
}

impl Refused {
    /// A vnode that `error` refuses, in place of which a leaf stands at the offset `leaf`.
    pub(super) fn new(error: AdbError, leaf: u32) -> Self {
        Self {
            error,
            holder: leaf,
            steps: Vec::new(),
        }
    }

    /// Goes on from the container that has just ended, at the offset `off`, if it is one of those that hold the vnode:
    /// `step` tells the step from that container to its child at the offset that it is given, if it has that child.
    #[cold]
    pub(super) fn held_by(&mut self, off: u32, step: impl FnOnce(u32) -> Option<Segment>) {
        if let Some(step) = step(self.holder) {
            self.steps.push(step);
            self.holder = off;
        }
    }

    /// The error, with the path from the root of the value, once the root has ended.
    pub(super) fn into_error(self) -> AdbError {
        let path = (self.steps.into_iter().rev()).fold(VPath::root(), |path, step| path.child(step));

        self.error.below(&path)
    }
}
