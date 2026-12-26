//! [`Step`]: the last step of a path that shares the one above it.

use super::{place::Place, segment::Segment, steps::Steps, tree_id::TreeId};

use std::{
    mem,
    panic::{RefUnwindSafe, UnwindSafe},
    sync::{Arc, OnceLock},
};

/// The last step of a path, shared with the copies of the path, and with those that go on below it.
///
/// It points to a [`Link`] behind a trait: a link remembers what it is asked for in cells of its own,
/// and clippy would otherwise warn, in the crate of a user as well, of any map whose keys hold a path
/// (`mutable_key_type`). What the cells hold has no part in how two paths compare, nor in how one hashes.
#[derive(Clone)]
pub(super) struct Step(Arc<dyn Shared>);

/// What a [`Step`] points to: a [`Link`], and nothing else.
/// It has the auto traits of a path that holds its segments itself.
trait Shared: Send + Sync + UnwindSafe + RefUnwindSafe {
    /// The link.
    fn link(&self) -> &Link;

    /// The link, for the path above to be taken out of it.
    fn link_mut(&mut self) -> &mut Link;
}

/// One step down a path.
struct Link {
    /// The path above.
    above: Steps,
    /// The segment that leads down from there.
    last:  Segment,
    /// How many segments the path has, this one included.
    len:   usize,
    /// All of them in one slice, once they were asked for so.
    all:   OnceLock<Box<[Segment]>>,
    /// Where the vnode of the path stands in the last tree that a longer path was followed down through it.
    place: Place,
}

impl Shared for Link {
    #[inline]
    fn link(&self) -> &Link {
        self
    }

    #[inline]
    fn link_mut(&mut self) -> &mut Link {
        self
    }
}

impl Step {
    /// The step that `last` makes down from `above`.
    pub(super) fn new(above: Steps, last: Segment) -> Self {
        let len = above.len() + 1;

        Self(Arc::new(Link {
            above,
            last,
            len,
            all: OnceLock::new(),
            place: Place::default(),
        }))
    }

    /// The path above.
    #[inline]
    pub(super) fn above(&self) -> &Steps {
        &self.0.link().above
    }

    /// The segment that leads down from there.
    #[inline]
    pub(super) fn last(&self) -> &Segment {
        &self.0.link().last
    }

    /// How many segments the path has.
    #[inline]
    pub(super) fn len(&self) -> usize {
        self.0.link().len
    }

    /// All the segments of the path, in order: gathered once, then kept for as long as the step is.
    pub(super) fn all(&self) -> &[Segment] {
        let link = self.0.link();

        link.all.get_or_init(|| {
            let mut segments = Vec::with_capacity(link.len);
            segments.push(link.last.clone());
            segments.extend(link.above.upward().cloned());
            segments.reverse();

            segments.into_boxed_slice()
        })
    }

    /// Where the vnode of the path stands in `tree`, if the step remembers it.
    #[inline]
    pub(super) fn place_in(&self, tree: TreeId) -> Option<u32> {
        self.0.link().place.in_tree(tree)
    }

    /// Remembers that the vnode of the path stands at `vnode` in `tree`, rather than where it stood in any other one.
    #[inline]
    pub(super) fn remember(&self, tree: TreeId, vnode: u32) {
        self.0.link().place.remember(tree, vnode);
    }

    /// Whether the step remembers where the vnode of the path stands in some tree.
    #[cfg(test)]
    pub(super) fn remembers(&self) -> bool {
        self.0.link().place.is_known()
    }

    /// Whether both are one step, shared.
    #[inline]
    pub(super) fn is(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }

    /// Takes the path above out of the step, where nothing else shares the step.
    fn take_above(&mut self) -> Option<Steps> {
        // Most often, something does, which the count tells at less cost than `get_mut`.
        if Arc::strong_count(&self.0) > 1 {
            return None;
        }

        let link = Arc::get_mut(&mut self.0)?.link_mut();

        Some(mem::take(&mut link.above))
    }
}

impl Drop for Link {
    /// Drops each path above that nothing else shares, one after the other:
    /// each would otherwise drop the one above it in turn, and a long path overflow the stack.
    fn drop(&mut self) {
        let mut above = mem::take(&mut self.above);

        while let Steps::Below(step) = &mut above
            && let Some(further) = step.take_above()
        {
            above = further;
        }
    }
}
