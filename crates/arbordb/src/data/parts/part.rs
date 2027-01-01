//! [`Part`] - what stands for a part of a container until its bytes are written.

use crate::{
    access::{MemTree, Writer},
    codec::NodeEncoder,
    data::{AData, Scalar},
    error::AdbResult,
    path::VPath,
};

/// What a container holds by reference: a value, whatever its type, or the tag of a variant.
pub(super) trait Told {
    /// Writes its bytes, and returns the offset of its vnode.
    fn encode(&self, enc: &mut NodeEncoder) -> AdbResult<u32>;

    /// Stores it at `at`, in memory.
    fn build(&self, tree: &MemTree, at: &VPath) -> AdbResult<()>;
}

impl<T: AData> Told for T {
    fn encode(&self, enc: &mut NodeEncoder) -> AdbResult<u32> {
        self.encode_node(enc)
    }

    fn build(&self, tree: &MemTree, at: &VPath) -> AdbResult<()> {
        self.store(tree, at)
    }
}

impl Told for &str {
    fn encode(&self, enc: &mut NodeEncoder) -> AdbResult<u32> {
        enc.text(self)
    }

    fn build(&self, tree: &MemTree, at: &VPath) -> AdbResult<()> {
        tree.put_scalar(at, Scalar::Str((*self).into()))
    }
}

/// A part of a container.
pub(super) enum Part<'t> {
    /// One that its type writes.
    Told(&'t dyn Told),
    /// One that a function wrote, or any of them once its bytes are written.
    Made(Made),
}

/// What became of a part.
///
/// It stands apart from [`Part`] for that one to take the room of a reference, and no more:
/// each container on the way down a value has its parts on the stack.
#[derive(Clone, Copy)]
pub(super) enum Made {
    /// A function wrote the scalar of this number in its place.
    Scalar(u32),
    /// The tree holds what a function wrote in its place.
    Built,
    /// Its vnode stands at this offset.
    Written(u32),
}

impl Part<'_> {
    /// Whether the tree holds what stands in the place of the part.
    pub(super) fn is_built(&self) -> bool {
        matches!(self, Self::Made(Made::Built))
    }

    /// The offset of its vnode, which is written.
    pub(super) fn offset(&self) -> u32 {
        match self {
            Self::Made(Made::Written(offset)) => *offset,
            _ => unreachable!("the parts of a container are written before it"),
        }
    }
}
