//! Read access to one value's tree, addressed by an intra-value [`VPath`].

use std::sync::Arc;

use super::unexpected;
use crate::{codec::DEFAULT_MAX_DEPTH, data::Scalar, error::AdbResult, value::Value, vnode::NodeKind, path::VPath};

/// Read access to the vnode tree of a single stored value.
///
/// Every method addresses a vnode by a [`VPath`] relative to the value's root.
/// Implemented by the codec-backed cursor over a stored blob and by a value in memory
/// ([`MemTree`](super::MemTree)); accessors hold one behind an `Arc<dyn Reader + 't>`.
///
/// A method that needs a vnode of a given kind, [`leaf_at`](Self::leaf_at), [`len_at`](Self::len_at)
/// or [`keys_at`](Self::keys_at), fails with [`UnexpectedNode`](crate::AdbError::UnexpectedNode)
/// where one of another kind stands, at the path or in place of the container that should hold it,
/// and with [`PathNotFound`](crate::AdbError::PathNotFound) where none does.
/// So does [`value_at`](Self::value_at), which takes a vnode of any kind at the path itself.
/// The value is sound either way: any method tells of a damaged one with [`Corrupt`](crate::AdbError::Corrupt).
pub trait Reader {
    /// The scalar at `at`, or `None` if nothing is there or it is not a leaf.
    fn scalar_at(&self, at: &VPath) -> AdbResult<Option<Scalar>>;

    /// The vnode kind at `at`, or `None` if nothing is there.
    fn kind_at(&self, at: &VPath) -> AdbResult<Option<NodeKind>>;

    /// The length of the list at `at`; errors if `at` is not a list.
    fn len_at(&self, at: &VPath) -> AdbResult<usize>;

    /// The field names (in order) of the object at `at`; errors if `at` is not an
    /// object.
    fn keys_at(&self, at: &VPath) -> AdbResult<Vec<String>>;

    /// Whether any vnode exists at `at`.
    fn exists_at(&self, at: &VPath) -> AdbResult<bool>;

    /// The scalar of the leaf at `at`; errors if `at` is not a leaf.
    ///
    /// It is the read of a type that one leaf holds, an [`AData`](crate::data::AData) written by hand included:
    /// its error tells what stands there, where the `None` of [`scalar_at`](Self::scalar_at) does not.
    ///
    /// By default, it asks `scalar_at`, then, where that finds no scalar, [`kind_at`](Self::kind_at) for what is there.
    fn leaf_at(&self, at: &VPath) -> AdbResult<Scalar> {
        match self.scalar_at(at)? {
            Some(scalar) => Ok(scalar),
            None => Err(unexpected(self, at, NodeKind::Leaf.as_str())),
        }
    }

    /// The vnode at `at`, whatever its kind, with all that it holds; errors if nothing is there.
    ///
    /// It is the read of a type that takes a vnode of any shape, as [`Value`] does:
    /// the cursor over a stored blob goes through its bytes once, rather than look for each vnode in turn.
    ///
    /// By default, it does look for each of them: it asks [`kind_at`](Self::kind_at) for what is there,
    /// then [`leaf_at`](Self::leaf_at), or [`len_at`](Self::len_at) or [`keys_at`](Self::keys_at),
    /// and itself for each child. So a reader that wraps another one passes on its answer.
    fn value_at(&self, at: &VPath) -> AdbResult<Value> {
        match self.kind_at(at)? {
            Some(NodeKind::Leaf) => self.leaf_at(at).map(Value::Leaf),
            Some(NodeKind::List) => {
                let elements = (0..self.len_at(at)? as u64).map(|index| self.value_at(&at.child_index(index)));

                elements.collect::<AdbResult<_>>().map(Value::List)
            }
            Some(NodeKind::Object) => {
                let fields = self.keys_at(at)?.into_iter().map(|name| {
                    let field = self.value_at(&at.child_key(name.as_str()))?;

                    Ok((name, field))
                });

                fields.collect::<AdbResult<_>>().map(Value::Node)
            }
            // No vnode stands at `at`, so the error never tells the kind named here.
            None => Err(unexpected(self, at, NodeKind::Object.as_str())),
        }
    }

    /// How many steps below the root of the value a vnode stands at most: how many segments its path has.
    ///
    /// It is the limit that the application gave the database when it opened it
    /// ([`ArborDbBuilder::max_depth`](crate::ArborDbBuilder::max_depth)): a vnode further down is neither read
    /// nor written ([`TooDeep`](crate::AdbError::TooDeep)). An [`AData`](crate::data::AData) written by hand
    /// that calls itself, where nothing stands in the value to stop it, may stop there.
    ///
    /// By default, it is 128, the limit of a database whose application sets none.
    /// A reader that wraps another one passes on its answer: under a higher limit,
    /// what is loaded or stored through it would otherwise be refused past 128 steps.
    fn max_depth(&self) -> u32 {
        DEFAULT_MAX_DEPTH
    }
}

impl Reader for Box<dyn Reader + '_> {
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

impl Reader for Arc<dyn Reader + '_> {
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
