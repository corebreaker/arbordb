//! [`Place`]: where the vnode of a path stands, which the path remembers for those that go on below it.

use super::tree_id::TreeId;

use std::sync::atomic::{fence, AtomicU32, AtomicU64, Ordering};

/// Where the vnode of a path stands in the last tree that a longer path was followed down through it, if any.
///
/// The threads that read a value through one accessor all follow paths that go on from the same one:
/// so a place is read with no lock, by a read that writes nothing.
/// It is made of several numbers, which are written one after the other, between two changes of a count.
/// A read looks at the count before them, and after: where another thread was writing them, the count tells,
/// and nothing of what was read is taken.
/// The path is then followed from further up, as where it remembers nothing.
#[derive(Default)]
pub(super) struct Place {
    /// How many changes the count itself went through: one before the place is written, and one after,
    /// so that an odd number tells that a thread is writing it.
    changes: AtomicU64,
    /// What tells the tree from any other one, or 0 as long as the path remembers nothing.
    tree:    AtomicU64,
    /// The state that the tree was in.
    state:   AtomicU64,
    /// Where the vnode stands there: the offset of its bytes in a stored value, or its number in one that writes edit.
    vnode:   AtomicU32,
}

impl Place {
    /// Where the vnode stands in `tree`, if that is what the path remembers.
    #[inline]
    pub(super) fn in_tree(&self, tree: TreeId) -> Option<u32> {
        let changes = self.changes.load(Ordering::Acquire);
        if self.tree.load(Ordering::Relaxed) != tree.tree.get() || self.state.load(Ordering::Relaxed) != tree.state {
            return None;
        }

        let vnode = self.vnode.load(Ordering::Relaxed);

        // A read that meets one number of a later place finds the count changed: this fence, and that of `remember`,
        // have it see the change that the other thread made before it wrote that number.
        fence(Ordering::Acquire);
        let unchanged = self.changes.load(Ordering::Relaxed) == changes;

        (unchanged && changes.is_multiple_of(2)).then_some(vnode)
    }

    /// Remembers that the vnode stands at `vnode` in `tree`, rather than where it stood in any other one,
    /// unless another thread is writing a place there, which the path then remembers.
    #[inline]
    pub(super) fn remember(&self, tree: TreeId, vnode: u32) {
        let changes = self.changes.load(Ordering::Relaxed);
        let begun = changes.is_multiple_of(2)
            && self
                .changes
                .compare_exchange(changes, changes + 1, Ordering::Acquire, Ordering::Relaxed)
                .is_ok();

        if !begun {
            return;
        }

        fence(Ordering::Release);
        self.tree.store(tree.tree.get(), Ordering::Relaxed);
        self.state.store(tree.state, Ordering::Relaxed);
        self.vnode.store(vnode, Ordering::Relaxed);

        self.changes.store(changes + 2, Ordering::Release);
    }

    /// Whether the path remembers where the vnode stands in some tree.
    #[cfg(test)]
    pub(super) fn is_known(&self) -> bool {
        self.tree.load(Ordering::Relaxed) != 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::path::TreeIds;

    use std::{
        sync::atomic::AtomicBool,
        thread::{scope, yield_now},
    };

    #[test]
    fn a_path_remembers_its_vnode_in_the_last_tree_alone_and_in_its_last_state() {
        let (one, other, place) = (TreeIds::default(), TreeIds::default(), Place::default());

        assert_eq!(place.in_tree(one.of(0)), None);

        place.remember(one.of(0), 7);
        assert_eq!(place.in_tree(one.of(0)), Some(7));
        assert_eq!(place.in_tree(one.of(1)), None);
        assert_eq!(place.in_tree(other.of(0)), None);

        place.remember(one.of(1), 8);
        assert_eq!(place.in_tree(one.of(0)), None);
        assert_eq!(place.in_tree(one.of(1)), Some(8));

        place.remember(other.of(1), 9);
        assert_eq!(place.in_tree(one.of(1)), None);
        assert_eq!(place.in_tree(other.of(1)), Some(9));
    }

    #[test]
    fn a_place_that_a_thread_is_writing_is_neither_read_nor_written_by_another() {
        let (tree, place) = (TreeIds::default(), Place::default());
        place.remember(tree.of(0), 7);

        // As a thread leaves the count until it wrote the last number.
        place.changes.fetch_add(1, Ordering::Relaxed);
        assert_eq!(place.in_tree(tree.of(0)), None);

        place.remember(tree.of(1), 8);
        assert_eq!(place.in_tree(tree.of(1)), None);

        // The place is the one that the thread wrote, and is replaced as any other from then on.
        place.changes.fetch_add(1, Ordering::Relaxed);
        assert_eq!(place.in_tree(tree.of(0)), Some(7));

        place.remember(tree.of(1), 8);
        assert_eq!(place.in_tree(tree.of(1)), Some(8));
    }

    #[test]
    fn a_thread_never_reads_a_vnode_where_another_one_writes_that_it_stands_in_another_tree() {
        /// How many trees the threads take in turn, in as many states.
        const TREES: usize = 3;

        let trees: [TreeIds; TREES] = Default::default();
        let (place, written) = (Place::default(), AtomicBool::new(false));

        // Where the vnode stands tells the tree, and its state.
        let in_turn = || (0..TREES * TREES).map(|turn| (trees[turn % TREES].of((turn / TREES) as u64), turn as u32));

        scope(|scope| {
            let writers = [(), ()].map(|()| {
                scope.spawn(|| {
                    for (tree, vnode) in (0..20_000).flat_map(|_| in_turn()) {
                        place.remember(tree, vnode);
                    }
                })
            });

            for _ in 0..2 {
                scope.spawn(|| {
                    while !written.load(Ordering::Relaxed) {
                        for (tree, vnode) in in_turn() {
                            assert!(place.in_tree(tree).is_none_or(|found| found == vnode));
                        }

                        yield_now();
                    }
                });
            }

            for writer in writers {
                writer.join().unwrap();
            }

            written.store(true, Ordering::Relaxed);
        });
    }
}
