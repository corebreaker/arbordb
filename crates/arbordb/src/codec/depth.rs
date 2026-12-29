//! [`Depth`] — how far below the root of its value a vnode stands, and how far one may.
//!
//! The code that stores a value, loads it, or drops it, calls itself at each step down,
//! and a stack that overflows ends the process, whoever built the value.
//! So a database takes no value nested deeper than a limit, which the application sets when it opens the database
//! ([`ArborDbBuilder::max_depth`](crate::ArborDbBuilder::max_depth)): it alone sizes the stacks of its threads.
//!
//! Whatever goes down a value carries the limit with the depth that it has reached, and counts its steps here:
//! a read of a blob ([`ArchivedNode`](super::ArchivedNode)), the encoder that writes one
//! ([`NodeEncoder`](super::NodeEncoder)), and the writes of a value in memory
//! ([`Value::try_set_value`](crate::Value::try_set_value), and [`Tree::put`](crate::access::Tree::put)
//! for those of a `store`).

use crate::error::{AdbError, AdbResult};

/// How many steps below the root of its value a vnode stands at most — how many segments its path has —,
/// unless the application sets another limit.
///
/// The smallest stack that matters is the 1 MiB of a main thread on Windows,
/// and a build that is not optimized takes the most of it: 128 steps fit there.
/// `serde_json` sets about the same limit, for the same reason.
pub(crate) const DEFAULT_MAX_DEPTH: u32 = 128;

/// How many more calls of itself a type may make than there are steps down to the deepest vnode,
/// before it is taken for one that never ends (see [`Depth::calls_left`]).
const SPARE: u32 = 16;

/// Where a vnode stands in its value, in steps below the root, and how many steps below it one may stand at most.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Depth {
    /// How many steps below the root of the value the vnode stands.
    steps: u32,
    /// How many steps below the root of the value any vnode stands at most.
    max:   u32,
}

impl Depth {
    /// The root of a value whose vnodes stand at most `max` steps below it.
    #[inline]
    pub(crate) fn root(max: u32) -> Self {
        Self {
            steps: 0,
            max,
        }
    }

    /// The root of a value that is read whatever its depth: for a walk along one path,
    /// which takes no more stack at each step, and hands what it finds to nothing that goes further down.
    #[inline]
    pub(crate) fn unlimited() -> Self {
        Self::root(u32::MAX)
    }

    /// `steps` steps further down, where a vnode may stand or not ([`check`](Self::check) tells).
    #[inline]
    pub(crate) fn below(self, steps: usize) -> Self {
        let steps = u32::try_from(steps).unwrap_or(u32::MAX);

        Self {
            steps: self.steps.saturating_add(steps),
            ..self
        }
    }

    /// One step further down, or [`TooDeep`](AdbError::TooDeep) where no vnode may stand.
    #[inline]
    pub(super) fn down(self) -> AdbResult<Self> {
        if self.steps >= self.max {
            return Err(self.too_deep());
        }

        Ok(Self {
            steps: self.steps + 1,
            ..self
        })
    }

    /// One step back up, as a container ends.
    /// It panics at the root, where no container has begun, whatever the build:
    /// an [`encode_node`](crate::data::AData::encode_node) written by hand forgot to begin the one that it ends.
    #[inline]
    pub(super) fn above(self) -> Self {
        let steps = self.steps.checked_sub(1);

        Self {
            steps: steps.expect("a list or an object ends that `NodeEncoder::begin` did not begin"),
            ..self
        }
    }

    /// Whether a vnode may stand there.
    #[inline]
    pub(crate) fn is_allowed(self) -> bool {
        self.steps <= self.max
    }

    /// Fails with [`TooDeep`](AdbError::TooDeep) where no vnode may stand.
    #[inline]
    pub(crate) fn check(self) -> AdbResult<()> {
        if !self.is_allowed() {
            return Err(self.too_deep());
        }

        Ok(())
    }

    /// How many steps further down a vnode may stand at most.
    #[inline]
    pub(crate) fn left(self) -> u32 {
        self.max.saturating_sub(self.steps)
    }

    /// How many times more a type that is loaded here may call itself before it is taken for one that never ends:
    /// where nothing stands, for a vnode one step further down each time,
    /// or where it stands, for an option or a newtype around the same vnode.
    ///
    /// Neither takes more stack than a step down the value does,
    /// so that a stack which holds the deepest value holds them too.
    /// A type that ends makes a few such calls, below the deepest vnode as anywhere else: [`SPARE`] is for them.
    #[inline]
    pub(crate) fn calls_left(self) -> u32 {
        self.left().saturating_add(SPARE)
    }

    /// The refusal of a vnode that stands past the limit.
    #[cold]
    #[inline(never)]
    pub(super) fn too_deep(self) -> AdbError {
        AdbError::TooDeep {
            max_depth: self.max,
        }
    }
}

impl Default for Depth {
    /// The root of a value under the limit that a database has unless the application sets another one.
    fn default() -> Self {
        Self::root(DEFAULT_MAX_DEPTH)
    }
}

#[cfg(test)]
mod tests {
    use std::assert_matches;

    use super::*;

    #[test]
    fn a_vnode_stands_as_deep_as_the_limit_and_no_deeper() {
        for max in [0, 1, 128, u32::MAX - 1] {
            let root = Depth::root(max);
            assert_eq!(root.left(), max);

            // Down to the limit, then past it, by one step or by many.
            let deepest = root.below(max as usize);
            assert!(root.check().is_ok());
            assert!(deepest.check().is_ok());
            assert_eq!(deepest.left(), 0);

            for deeper in [deepest.below(1), root.below(max as usize + 1), root.below(usize::MAX)] {
                assert_matches!(deeper.check(), Err(AdbError::TooDeep { max_depth }) if max_depth == max);
                assert_eq!(deeper.left(), 0);
            }

            // So does a walk, one step at a time.
            assert_matches!(deepest.down(), Err(AdbError::TooDeep { max_depth }) if max_depth == max);
            assert_eq!(deepest.below(1).above(), deepest);
        }

        assert_eq!(Depth::root(2).below(1).down().unwrap(), Depth::root(2).below(2));
        assert_eq!(Depth::default(), Depth::root(128));
    }

    #[test]
    fn a_walk_with_no_limit_goes_down_any_path() {
        for steps in [0, 1_000_000, usize::MAX] {
            assert!(Depth::unlimited().below(steps).check().is_ok());
        }
    }

    #[test]
    fn a_type_may_call_itself_a_few_times_more_than_there_are_steps_left() {
        let root = Depth::root(3);

        // Past the limit, where no vnode stands, as at it.
        for (steps, calls) in [(0, 3 + SPARE), (2, 1 + SPARE), (3, SPARE), (9, SPARE)] {
            assert_eq!(root.below(steps).calls_left(), calls, "{steps} steps below the root");
        }

        assert_eq!(Depth::root(u32::MAX).calls_left(), u32::MAX);
    }
}
