//! [`InPlace`] — a read of a stored value in place, out of the bytes that hold it.
//!
//! The reader of a snapshot ([`ArchivedReader`](super::ArchivedReader)), the cursor of a write transaction
//! ([`MutCursor`](super::MutCursor)) and the draft of a file's entry ([`Draft`](crate::txn::Draft))
//! each find these bytes in a way of their own. Once they have them, they all read through this one.

use super::{meter::Meter, unexpected::stopped, Reader};
use crate::{
    codec::ArchivedNode,
    data::Scalar,
    error::{AdbError, AdbResult},
    path::{TreeState, VPath},
    value::Value,
    vnode::NodeKind,
};

/// One read of a stored value, whose bytes are borrowed for its span.
pub(crate) struct InPlace<'a> {
    /// The root vnode of the value.
    root:  ArchivedNode<'a>,
    /// What the reads of the value have taken of its bytes, this one included.
    meter: &'a Meter,
    /// What tells the value from any other one, for the paths to remember where its vnodes stand:
    /// they are the same ones at each read of a `load`, or go on below them (see [`VPath::follow`]).
    tree:  TreeState<'a>,
}

impl<'a> InPlace<'a> {
    /// Begins one more read of the value whose root vnode is `root`, and which `tree` tells from any other:
    /// `meter` counts it, and refuses it once the reads of a corrupted value took too many bytes ([`Meter::begin`]).
    #[inline]
    pub(crate) fn begin(root: ArchivedNode<'a>, meter: &'a Meter, tree: TreeState<'a>) -> AdbResult<Self> {
        meter.begin(root)?;

        Ok(Self {
            root,
            meter,
            tree,
        })
    }

    /// The vnode at `at`, or `None` if nothing is there.
    #[inline]
    fn node(&self, at: &VPath) -> AdbResult<Option<ArchivedNode<'a>>> {
        self.root.navigate_in(at, Some(self.tree))
    }

    /// What `read` takes of the vnode at `at`, which must be of the kind `needed`:
    /// `read` answers `None` for a vnode of any other, and the read then fails, as it does where nothing stands
    /// (see [`unexpected`](super::unexpected())).
    ///
    /// It goes down the value once, whatever it answers: an untagged enum fails so for each variant that it gives up.
    /// It is inlined into each read of a scalar, and into each count of a list, which a call would slow by a tenth.
    #[inline(always)]
    fn read_at<T>(
        &self,
        at: &VPath,
        needed: NodeKind,
        read: impl FnOnce(ArchivedNode<'a>) -> AdbResult<Option<T>>,
    ) -> AdbResult<T> {
        let (node, steps) = self.root.follow(at, Some(self.tree))?;
        if !node.is_within_reach() {
            return Err(node.out_of_reach());
        }

        if steps == at.len()
            && let Some(answer) = read(node)?
        {
            return Ok(answer);
        }

        Err(refused(at, steps, node, needed))
    }
}

/// The error of a read that needs, at `at`, a vnode of the kind `needed`,
/// where `at` leads `steps` steps down the value, to `last`, and no further.
///
/// It takes the vnode itself: a reference to it would have each read that passes write the vnode to the stack.
#[cold]
fn refused(at: &VPath, steps: usize, last: ArchivedNode<'_>, needed: NodeKind) -> AdbError {
    match last.kind() {
        Ok(found) => stopped(at, steps, found, needed.as_str()),
        Err(error) => error,
    }
}

/// Each read is inlined into the reader that begins it, but that of a vnode with all that it holds:
/// a call in between would slow the read of a scalar by a quarter.
impl Reader for InPlace<'_> {
    #[inline(always)]
    fn scalar_at(&self, at: &VPath) -> AdbResult<Option<Scalar>> {
        match self.node(at)? {
            Some(node) => self.meter.scalar(node),
            None => Ok(None),
        }
    }

    #[inline(always)]
    fn kind_at(&self, at: &VPath) -> AdbResult<Option<NodeKind>> {
        match self.node(at)? {
            Some(node) => Ok(Some(node.kind()?)),
            None => Ok(None),
        }
    }

    #[inline(always)]
    fn len_at(&self, at: &VPath) -> AdbResult<usize> {
        self.read_at(at, NodeKind::List, ArchivedNode::len_if_list)
    }

    #[inline(always)]
    fn keys_at(&self, at: &VPath) -> AdbResult<Vec<String>> {
        let keys = self.read_at(at, NodeKind::Object, |node| node.keys_if_object())?;

        Ok(self.meter.names(keys))
    }

    #[inline(always)]
    fn exists_at(&self, at: &VPath) -> AdbResult<bool> {
        Ok(self.node(at)?.is_some())
    }

    #[inline(always)]
    fn leaf_at(&self, at: &VPath) -> AdbResult<Scalar> {
        let leaf = self.read_at(at, NodeKind::Leaf, |node| node.leaf())?;

        self.meter.decode(leaf)
    }

    fn value_at(&self, at: &VPath) -> AdbResult<Value> {
        // A vnode of any kind will do: the read fails only where none stands, by an error that never tells the kind
        // named here.
        self.read_at(at, NodeKind::Object, |node| self.meter.value(node).map(Some))
    }

    fn max_depth(&self) -> u32 {
        self.root.depth().left()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        codec::{encode, ArchivedValue, Depth, Layout},
        path::TreeIds,
    };

    #[test]
    fn a_read_in_place_tells_how_deep_the_database_takes_a_value() {
        let blob = encode(&Value::default(), Layout::NEWEST, Depth::default()).unwrap();
        let (meter, ids) = (Meter::default(), TreeIds::default());

        for max in [0, 1, 128, 200] {
            let root = ArchivedValue::new(&blob, Depth::root(max)).unwrap().root();
            let read = InPlace::begin(root, &meter, ids.in_state(0)).unwrap();

            assert_eq!(read.max_depth(), max);
        }
    }
}
