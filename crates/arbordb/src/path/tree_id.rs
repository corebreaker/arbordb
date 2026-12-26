//! [`TreeId`]: what tells a tree of vnodes from any other one, for a path to remember where its vnode stands there.

use std::{
    num::NonZeroU64,
    sync::{
        atomic::{AtomicU64, Ordering},
        OnceLock,
    },
};

/// What tells a tree of vnodes, in one of its states, from any other one: that of a stored value,
/// or that of a value in memory, which writes edit.
/// The state changes once a vnode may stand elsewhere than where a path remembers it.
///
/// The address of the tree would not do: a path may outlive the tree, and another one take its place in memory.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) struct TreeId {
    /// What tells the tree from any other one.
    pub(super) tree:  NonZeroU64,
    /// The state that the tree is in, as it numbers them.
    pub(super) state: u64,
}

/// The ids of a tree of vnodes, one for each of its states ([`TreeId`]).
///
/// What tells the tree from any other one is taken the first time that a path asks for it:
/// most often none does, since a path that leads a few steps down remembers nothing,
/// and the threads that read a value each would all count at one place.
#[derive(Default)]
pub(crate) struct TreeIds(OnceLock<NonZeroU64>);

impl TreeIds {
    /// The id of the tree in the `state` given.
    #[inline]
    pub(crate) fn of(&self, state: u64) -> TreeId {
        TreeId {
            tree: *self.0.get_or_init(unique),
            state,
        }
    }

    /// The tree in the `state` given, for the paths that are followed down it to ask for its id.
    #[inline]
    pub(crate) fn in_state(&self, state: u64) -> TreeState<'_> {
        TreeState {
            ids: self,
            state,
        }
    }
}

/// A tree of vnodes, in one of its states, whose id is told once a path asks for it.
#[derive(Clone, Copy)]
pub(crate) struct TreeState<'a> {
    /// The ids of the tree.
    ids:   &'a TreeIds,
    /// The state that it is in.
    state: u64,
}

impl TreeState<'_> {
    /// The id of the tree in that state.
    #[inline]
    pub(crate) fn id(self) -> TreeId {
        self.ids.of(self.state)
    }
}

/// A number that no tree has had yet.
#[cold]
fn unique() -> NonZeroU64 {
    static TAKEN: AtomicU64 = AtomicU64::new(0);

    NonZeroU64::MIN.saturating_add(TAKEN.fetch_add(1, Ordering::Relaxed))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_tree_has_one_id_in_each_state_which_no_other_tree_has() {
        let (one, other) = (TreeIds::default(), TreeIds::default());

        assert_ne!(one.of(0), one.of(1));

        for state in [0, 1, 7] {
            assert_eq!(one.of(state), one.of(state));
            assert_eq!(one.of(state), one.in_state(state).id());
            assert_ne!(one.of(state), other.of(state));
        }
    }
}
