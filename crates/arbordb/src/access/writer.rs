//! Read/write access to one value's tree, addressed by an intra-value [`VPath`].

use std::sync::Arc;

use super::Reader;
use crate::{data::Scalar, error::AdbResult, value::Value, vnode::NodeKind, path::VPath};

/// Read/write access to the vnode tree of a single value being built or edited.
///
/// A write that the value has no room for — through a leaf or a container of the other kind,
/// or past the end of a list — fails with [`UnexpectedNode`](crate::AdbError::UnexpectedNode)
/// or [`IndexOutOfRange`](crate::AdbError::IndexOutOfRange), and changes nothing.
/// Building a value for `store`, in a new [`MemTree`](super::MemTree),
/// so does a write that would replace a vnode an earlier write placed:
/// a container, with what the other writes put in it, or a leaf,
/// which a second scalar there refuses with [`NodeWrittenTwice`](crate::AdbError::NodeWrittenTwice).
///
/// Through the writer of a mutable accessor from [`fetch_mut`](crate::txn::WriteTxn::fetch_mut),
/// each call is one mutation of the transaction, which a unique index judges alone:
/// [`store`](super::store()) stores a value through it in one.
pub trait Writer: Reader {
    /// Sets `scalar` at `at`, creating missing containers along the way.
    fn put_scalar(&self, at: &VPath, scalar: Scalar) -> AdbResult<()>;

    /// Ensures an (initially empty) container exists at `at` — a list when `list`,
    /// otherwise an object — so empty containers still materialize.
    /// A container of that kind already there is kept, with what it holds.
    fn ensure_container(&self, at: &VPath, list: bool) -> AdbResult<()>;

    /// Removes the subtree at `at`, returning whether anything was removed.
    fn remove(&self, at: &VPath) -> AdbResult<bool>;
}

impl Reader for Box<dyn Writer + '_> {
    fn scalar_at(&self, at: &VPath) -> AdbResult<Option<Scalar>> {
        (**self).scalar_at(at)
    }

    fn kind_at(&self, at: &VPath) -> AdbResult<Option<NodeKind>> {
        (**self).kind_at(at)
    }

    fn len_at(&self, at: &VPath) -> AdbResult<usize> {
        (**self).len_at(at)
    }

    fn keys_at(&self, at: &VPath) -> AdbResult<Vec<String>> {
        (**self).keys_at(at)
    }

    fn exists_at(&self, at: &VPath) -> AdbResult<bool> {
        (**self).exists_at(at)
    }

    fn leaf_at(&self, at: &VPath) -> AdbResult<Scalar> {
        (**self).leaf_at(at)
    }

    fn value_at(&self, at: &VPath) -> AdbResult<Value> {
        (**self).value_at(at)
    }

    fn max_depth(&self) -> u32 {
        (**self).max_depth()
    }
}

impl Writer for Box<dyn Writer + '_> {
    fn put_scalar(&self, at: &VPath, scalar: Scalar) -> AdbResult<()> {
        (**self).put_scalar(at, scalar)
    }

    fn ensure_container(&self, at: &VPath, list: bool) -> AdbResult<()> {
        (**self).ensure_container(at, list)
    }

    fn remove(&self, at: &VPath) -> AdbResult<bool> {
        (**self).remove(at)
    }
}

impl Reader for Arc<dyn Writer + '_> {
    fn scalar_at(&self, at: &VPath) -> AdbResult<Option<Scalar>> {
        (**self).scalar_at(at)
    }

    fn kind_at(&self, at: &VPath) -> AdbResult<Option<NodeKind>> {
        (**self).kind_at(at)
    }

    fn len_at(&self, at: &VPath) -> AdbResult<usize> {
        (**self).len_at(at)
    }

    fn keys_at(&self, at: &VPath) -> AdbResult<Vec<String>> {
        (**self).keys_at(at)
    }

    fn exists_at(&self, at: &VPath) -> AdbResult<bool> {
        (**self).exists_at(at)
    }

    fn leaf_at(&self, at: &VPath) -> AdbResult<Scalar> {
        (**self).leaf_at(at)
    }

    fn value_at(&self, at: &VPath) -> AdbResult<Value> {
        (**self).value_at(at)
    }

    fn max_depth(&self) -> u32 {
        (**self).max_depth()
    }
}

impl Writer for Arc<dyn Writer + '_> {
    fn put_scalar(&self, at: &VPath, scalar: Scalar) -> AdbResult<()> {
        (**self).put_scalar(at, scalar)
    }

    fn ensure_container(&self, at: &VPath, list: bool) -> AdbResult<()> {
        (**self).ensure_container(at, list)
    }

    fn remove(&self, at: &VPath) -> AdbResult<bool> {
        (**self).remove(at)
    }
}
