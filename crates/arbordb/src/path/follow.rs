//! Following a [`VPath`] down a tree of vnodes ([`Vnodes`]), each of which it leads to from the one above it.
//!
//! A `load` reaches each part of a value by its path from the root of the value, and so does a `store` that builds one.
//! Were each path followed whole, the one of a vnode would take as long as all those above it put together,
//! and a value would take a time that grows with the square of its depth.
//! So a path that shares the one above it ([`Steps::Below`]) remembers where each vnode on the way stands,
//! once it was followed through it: the paths that go on from there start from the closest vnode.

use std::slice;

use smallvec::SmallVec;

use super::{step::Step, steps::Steps, tree_id::TreeId, Segment, VPath};

/// A tree of vnodes, each of which stands at a place that a number tells: what a path is followed down.
///
/// It is a view of the tree, handed by value: a reference to one would have each read write it to the stack first.
pub(crate) trait Vnodes: Copy {
    /// Why a step down the tree fails.
    type Error;

    /// What tells the tree from any other one, for the paths to remember where its vnodes stand,
    /// or `None` for a tree that one path alone goes down, which is then followed from the root.
    /// Only a path that may remember asks for it.
    fn id(self) -> Option<TreeId>;

    /// Where the root stands.
    fn root(self) -> u32;

    /// Follows `segments` down from the vnode at `vnode`, as far as they lead.
    fn down(self, vnode: u32, segments: &[Segment]) -> Result<Arrival, Self::Error>;

    /// Whether the vnode that a path remembers at `vnode` still stands there.
    /// It does, unless the tree has lost some vnode since it took its [`id`](Self::id).
    #[inline]
    fn stands(self, _vnode: u32) -> bool {
        true
    }
}

/// How far some segments lead down a tree.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) struct Arrival {
    /// Where the last vnode on the way stands.
    pub(crate) vnode: u32,
    /// How many of the segments lead there: all of them, unless one leads nowhere.
    pub(crate) steps: usize,
}

impl VPath {
    /// Follows this path down `tree`, from its root, as far as it leads.
    #[inline]
    pub(crate) fn follow<T: Vnodes>(&self, tree: T) -> Result<Arrival, T::Error> {
        match self.steps.own() {
            Some(segments) => tree.down(tree.root(), segments),
            None => from_closest(&self.steps, tree, false),
        }
    }

    /// Follows this path down `tree`, as [`follow`](Self::follow) does, but for its last segment:
    /// down to the vnode that holds the one that the whole path leads to. The root leads to itself.
    #[inline]
    pub(crate) fn follow_above<T: Vnodes>(&self, tree: T) -> Result<Arrival, T::Error> {
        if let Steps::Below(step) = &self.steps {
            return from_closest(step.above(), tree, true);
        }

        let segments = self.steps.own().unwrap_or_default();

        tree.down(tree.root(), &segments[..segments.len().saturating_sub(1)])
    }
}

/// Follows `path` from the closest vnode on the way that it remembers in `tree`,
/// and remembers each one that it goes through from there, the last one included where a longer path goes `through` it.
#[inline(never)]
fn from_closest<T: Vnodes>(path: &Steps, tree: T, through: bool) -> Result<Arrival, T::Error> {
    let id = tree.id();

    // The steps left to take, from the last one up.
    let mut left: SmallVec<&Step, 4> = SmallVec::new();

    let mut above = path;
    let mut arrival = loop {
        let Steps::Below(step) = above else {
            let segments = above.own().unwrap_or_default();
            let arrival = tree.down(tree.root(), segments)?;
            if arrival.steps < segments.len() {
                return Ok(arrival);
            }

            break arrival;
        };

        if let Some(id) = id
            && let Some(vnode) = step.place_in(id)
            && tree.stands(vnode)
        {
            break Arrival {
                vnode,
                steps: step.len(),
            };
        }

        left.push(step);
        above = step.above();
    };

    while let Some(step) = left.pop() {
        let below = tree.down(arrival.vnode, slice::from_ref(step.last()))?;
        if below.steps == 0 {
            break;
        }

        arrival = Arrival {
            vnode: below.vnode,
            steps: step.len(),
        };

        // A path goes through each vnode on its way but the last one, most often a leaf, which none goes through.
        if (through || !left.is_empty())
            && let Some(tree) = id
        {
            step.remember(tree, below.vnode);
        }
    }

    Ok(arrival)
}

#[cfg(test)]
mod tests {
    use std::{cell::RefCell, convert::Infallible};

    use super::*;
    use crate::path::TreeIds;

    /// A tree each vnode of which holds one child, at the index 0, and stands one further than the one above it,
    /// down to the vnode at `depth`: it records the vnodes that a path takes a step down from.
    struct Shaft {
        /// Its id, if it has one.
        id:    Option<TreeId>,
        /// Where its last vnode stands.
        depth: u32,
        /// The vnodes from which a step was taken, in order.
        steps: RefCell<Vec<u32>>,
        /// The first vnode that stands no more where a path may remember it.
        lost:  u32,
    }

    /// An id that no other tree has.
    fn id() -> TreeId {
        TreeIds::default().of(0)
    }

    impl Shaft {
        fn new(id: Option<TreeId>, depth: u32) -> Self {
            Self {
                id,
                depth,
                steps: RefCell::new(Vec::new()),
                lost: u32::MAX,
            }
        }

        /// How far `path` leads, and the vnodes that it took a step down from.
        fn followed(&self, path: &VPath) -> (Arrival, Vec<u32>) {
            let Ok(arrival) = path.follow(self);

            (arrival, self.steps.take())
        }
    }

    impl Vnodes for &Shaft {
        type Error = Infallible;

        fn id(self) -> Option<TreeId> {
            self.id
        }

        fn root(self) -> u32 {
            0
        }

        fn down(self, mut vnode: u32, segments: &[Segment]) -> Result<Arrival, Infallible> {
            let mut steps = 0;

            for segment in segments {
                self.steps.borrow_mut().push(vnode);
                if *segment != Segment::Index(0) || vnode == self.depth {
                    break;
                }

                vnode += 1;
                steps += 1;
            }

            Ok(Arrival {
                vnode,
                steps,
            })
        }

        fn stands(self, vnode: u32) -> bool {
            vnode < self.lost
        }
    }

    /// The path that leads `len` steps down a [`Shaft`], made one step at a time.
    fn down(len: u32) -> VPath {
        (0..len).fold(VPath::root(), |path, _| path.child_index(0))
    }

    /// How far a path leads that goes `steps` steps down a [`Shaft`].
    fn down_to(steps: u32) -> Arrival {
        Arrival {
            vnode: steps,
            steps: steps as usize,
        }
    }

    #[test]
    fn a_path_leads_as_far_as_the_tree_goes() {
        for named in [false, true] {
            let shaft = |depth| Shaft::new(named.then(id), depth);

            for len in [0, 1, 2, 3, 16, 17, 18, 40] {
                let path = down(len);

                // The end of the tree stops it, wherever it is, and so does a segment that leads nowhere.
                for depth in 0..len {
                    assert_eq!(shaft(depth).followed(&path).0, down_to(depth), "{len} segments");
                }

                let shaft = shaft(40);
                assert_eq!(shaft.followed(&path).0, down_to(len));

                let astray = path.child_name("none").child_index(0);
                assert_eq!(shaft.followed(&astray).0, down_to(len));
            }
        }
    }

    #[test]
    fn a_path_starts_from_the_closest_vnode_that_the_one_above_it_remembers() {
        let shaft = Shaft::new(Some(id()), 100);
        let above = down(40);

        // The first path goes through each vnode, and those below the same one take the last step alone.
        let first = above.child_index(0);
        assert_eq!(shaft.followed(&first), (down_to(41), (0..41).collect()));
        assert_eq!(shaft.followed(&above.child_index(0)), (down_to(41), vec![40]));
        assert_eq!(shaft.followed(&above.child_name("none")), (down_to(40), vec![40]));

        // One that goes on from `first`, whose vnode nothing went through yet, takes one step more.
        assert_eq!(shaft.followed(&first.child_index(0)), (down_to(42), vec![40, 41]));
        assert_eq!(shaft.followed(&first.child_index(0)), (down_to(42), vec![41]));

        // So does the path above itself, from the one above it.
        assert_eq!(shaft.followed(&above), (down_to(40), Vec::new()));
        assert_eq!(shaft.followed(&down(39).child_index(0)).1.len(), 40);
    }

    #[test]
    fn a_path_leads_to_the_vnode_above_its_own_which_it_remembers_there() {
        let above = |shaft: &Shaft, path: &VPath| {
            let Ok(arrival) = path.follow_above(shaft);

            (arrival, shaft.steps.take())
        };

        for len in [0, 1, 2, 3, 16, 17, 18, 40] {
            let shaft = Shaft::new(Some(id()), 100);
            let path = down(len);
            let up = len.saturating_sub(1);

            // Down each step but the last one, whatever stands where that one leads.
            assert_eq!(above(&shaft, &path), (down_to(up), (0..up).collect()), "{len} segments");
            assert_eq!(above(&shaft, &path.child_name("none")).0, down_to(len));

            // Then from the vnode above, where the path shares the one of that vnode.
            let again = if up > 16 { Vec::new() } else { (0..up).collect() };
            assert_eq!(above(&shaft, &path).1, again, "{len} segments");

            // The end of the tree stops it, as it does the whole path.
            assert_eq!(above(&Shaft::new(None, 1), &path).0, down_to(up.min(1)));
        }
    }

    #[test]
    fn a_path_remembers_no_vnode_of_a_tree_with_no_id_nor_one_of_another_tree() {
        let above = down(40);
        let path = above.child_index(0);
        let whole: Vec<u32> = (0..41).collect();

        let nameless = Shaft::new(None, 100);
        for _ in 0..2 {
            assert_eq!(nameless.followed(&path), (down_to(41), whole.clone()));
        }

        // The last tree that it was followed down is the one it remembers: it is followed whole down any other,
        // which may stop before the vnode that it remembers in the last one.
        let (one, other) = (Shaft::new(Some(id()), 100), Shaft::new(Some(id()), 30));

        assert_eq!(one.followed(&path), (down_to(41), whole.clone()));
        assert_eq!(one.followed(&path), (down_to(41), vec![40]));
        assert_eq!(other.followed(&path), (down_to(30), (0..31).collect()));
        assert_eq!(other.followed(&path), (down_to(30), vec![30]));
        assert_eq!(one.followed(&path), (down_to(41), vec![40]));
    }

    #[test]
    fn a_path_forgets_a_vnode_that_stands_no_more() {
        let mut shaft = Shaft::new(Some(id()), 100);
        let path = down(40);

        shaft.followed(&path);
        assert_eq!(shaft.followed(&path).1, [39]);

        // From the closest vnode that still stands, whatever stands no more below it.
        shaft.lost = 30;
        assert_eq!(shaft.followed(&path).1, (29..40).collect::<Vec<_>>());

        // The ones that the path goes through again are remembered anew.
        shaft.lost = u32::MAX;
        assert_eq!(shaft.followed(&path).1, [39]);
    }
}
