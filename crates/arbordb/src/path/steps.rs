//! [`Steps`]: the segments of a [`VPath`](super::VPath), held so that the paths that go on below it share them.
//!
//! A `load` goes down a value with the path of each vnode on the way, and so does a `store` that builds one.
//! Were each of these paths a copy of the one above it, and one segment more,
//! they would take a time and a memory that grow with the square of the depth.
//! So a path longer than a few segments holds the last one alone, beside the path above it,
//! which it shares with every other one that goes on from there ([`Step`]).

use super::{segment::Segment, step::Step};

use std::{
    hash::{Hash, Hasher},
    mem,
};

/// How many segments a path that grows one step at a time holds itself, before it shares those above the last one:
/// up to there, they are copied, and followed, faster than they are shared.
const OWN: usize = 16;

/// How many segments a path has room for at once, when it comes to hold more than it does in place.
const ROOM: usize = 8;

/// The segments of a path, from the root down.
/// Two paths that have the same ones are equal, and hash alike, whatever holds them.
///
/// A path is a part of [`AdbError`](crate::AdbError), and so of every `AdbResult`, which its size bounds from below:
/// it has room in place for two segments, all that the paths of most reads have.
///
/// Its tag takes eight bytes, each of which is written: a path is most often moved as soon as it is made,
/// and a move that reads eight bytes, where one of them alone has just been written, waits for some 5 ns.
#[derive(Clone, Default)]
#[repr(u64)]
pub(super) enum Steps {
    /// None: the root.
    #[default]
    Root,
    /// One, in place.
    One([Segment; 1]),
    /// Two, in place.
    Two([Segment; 2]),
    /// More, which the path holds itself: [`OWN`] at most, or as many as the text it was read from has.
    Own(Vec<Segment>),
    /// The last one, below the path above it, which is shared.
    Below(Step),
}

impl Steps {
    /// How many segments there are.
    #[inline]
    pub(super) fn len(&self) -> usize {
        match self {
            Self::Root => 0,
            Self::One(_) => 1,
            Self::Two(_) => 2,
            Self::Own(segments) => segments.len(),
            Self::Below(step) => step.len(),
        }
    }

    /// The segments, in order, where the path holds them all itself.
    #[inline]
    pub(super) fn own(&self) -> Option<&[Segment]> {
        match self {
            Self::Root => Some(&[]),
            Self::One(segments) => Some(segments),
            Self::Two(segments) => Some(segments),
            Self::Own(segments) => Some(segments),
            Self::Below(_) => None,
        }
    }

    /// The segments, in order. Those that the path shares are gathered once, then kept for as long as it lives.
    pub(super) fn all(&self) -> &[Segment] {
        match self {
            Self::Below(step) => step.all(),
            _ => self.own().unwrap_or_default(),
        }
    }

    /// The segments, from the last one up to the first, gathered nowhere.
    pub(super) fn upward(&self) -> Upward<'_> {
        Upward {
            steps: self,
            left:  self.len(),
        }
    }

    /// The last segment, if any.
    #[inline]
    pub(super) fn last(&self) -> Option<&Segment> {
        match self {
            Self::Below(step) => Some(step.last()),
            _ => self.own()?.last(),
        }
    }

    /// These segments, and `segment` after them.
    #[inline]
    pub(super) fn child(&self, segment: Segment) -> Self {
        match self {
            Self::Root => Self::One([segment]),
            Self::One([first]) => Self::Two([first.clone(), segment]),
            _ => self.further(segment),
        }
    }

    /// [`child`](Self::child), for one segment more than a path has room for in place.
    #[inline(never)]
    fn further(&self, segment: Segment) -> Self {
        match self.own() {
            Some(segments) if segments.len() < OWN => {
                let mut further = Vec::with_capacity(segments.len() + 1);
                further.extend_from_slice(segments);
                further.push(segment);

                Self::Own(further)
            }
            _ => Self::Below(Step::new(self.clone(), segment)),
        }
    }

    /// Adds `segment` after these ones.
    pub(super) fn push(&mut self, segment: Segment) {
        self.push_within(OWN, segment);
    }

    /// Adds `segment`, read from the text of a path, after these ones: the path holds them all itself.
    #[inline(always)]
    pub(super) fn push_read(&mut self, segment: Segment) {
        self.push_within(usize::MAX, segment);
    }

    /// Adds `segment` after these ones, which the path shares once it holds `own` of them itself.
    #[inline(always)]
    fn push_within(&mut self, own: usize, segment: Segment) {
        // Each segment is moved on its own: these steps moved whole, for each one added, would take twice as long.
        match self {
            Self::Root => *self = Self::One([segment]),
            Self::One([first]) => *self = Self::Two([taken(first), segment]),
            Self::Two([first, second]) => {
                let mut segments = Vec::with_capacity(ROOM);
                segments.push(taken(first));
                segments.push(taken(second));
                segments.push(segment);

                *self = Self::Own(segments);
            }
            Self::Own(segments) if segments.len() < own => segments.push(segment),
            Self::Own(_) | Self::Below(_) => *self = Self::Below(Step::new(mem::take(self), segment)),
        }
    }

    /// Takes the last of these segments out, and returns whether there was one.
    pub(super) fn pop(&mut self) -> bool {
        let Some(above) = self.len().checked_sub(1) else {
            return false;
        };

        match self {
            Self::Own(segments) => segments.truncate(above),
            _ => *self = self.prefix(above),
        }

        true
    }

    /// The first `len` of these segments, shared where they are here.
    pub(super) fn prefix(&self, len: usize) -> Self {
        let mut steps = self;
        while steps.len() > len
            && let Self::Below(step) = steps
        {
            steps = step.above();
        }

        match steps.own() {
            Some(segments) => segments[..len].into(),
            None => steps.clone(),
        }
    }
}

/// What `segment` holds, out of steps that are about to be replaced.
#[inline(always)]
fn taken(segment: &mut Segment) -> Segment {
    mem::replace(segment, Segment::Index(0))
}

impl From<&[Segment]> for Steps {
    /// The path of `segments`, which it holds itself, however many they are.
    fn from(segments: &[Segment]) -> Self {
        match segments {
            [] => Self::Root,
            [only] => Self::One([only.clone()]),
            [first, second] => Self::Two([first.clone(), second.clone()]),
            more => Self::Own(more.to_vec()),
        }
    }
}

impl PartialEq for Steps {
    fn eq(&self, other: &Self) -> bool {
        if self.len() != other.len() {
            return false;
        }

        // From the last segment up: that is where two paths most often differ, below a path that they share.
        let (mut steps, mut other) = (self, other);
        while let (Self::Below(step), Self::Below(others)) = (steps, other) {
            if step.is(others) {
                return true;
            }

            if step.last() != others.last() {
                return false;
            }

            (steps, other) = (step.above(), others.above());
        }

        steps.upward().eq(other.upward())
    }
}

impl Eq for Steps {}

impl Hash for Steps {
    fn hash<H: Hasher>(&self, state: &mut H) {
        state.write_usize(self.len());

        for segment in self.upward() {
            segment.hash(state);
        }
    }
}

/// The segments of a path, from the last one up to the first (see [`Steps::upward`]).
pub(super) struct Upward<'a> {
    /// The path that holds the ones left, which are its first ones.
    steps: &'a Steps,
    /// How many are left.
    left:  usize,
}

impl<'a> Iterator for Upward<'a> {
    type Item = &'a Segment;

    #[inline]
    fn next(&mut self) -> Option<&'a Segment> {
        self.left = self.left.checked_sub(1)?;

        match self.steps {
            Steps::Below(step) => {
                self.steps = step.above();

                Some(step.last())
            }
            steps => steps.own()?.get(self.left),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::{
        collections::{HashSet, VecDeque},
        hash::{BuildHasher, RandomState},
        iter,
    };

    /// The segments of a path of `len` steps, names and indices in turn, no two of which are equal.
    fn segments(len: usize) -> Vec<Segment> {
        (0..len)
            .map(|step| match step % 2 {
                0 => Segment::Name(format!("step-{step}").into()),
                _ => Segment::Index(step as u64),
            })
            .collect()
    }

    /// A path that holds `segments` itself, however many they are, as one read from a text does.
    fn read(segments: &[Segment]) -> Steps {
        let mut steps = Steps::Root;
        for segment in segments {
            steps.push_read(segment.clone());
        }

        steps
    }

    /// The path of `segments`, made one step at a time, each a child of the one before it.
    fn grown(segments: &[Segment]) -> Steps {
        segments
            .iter()
            .fold(Steps::Root, |steps, segment| steps.child(segment.clone()))
    }

    /// The path of `segments`, made one step at a time, each added in place.
    fn pushed(segments: &[Segment]) -> Steps {
        let mut steps = Steps::Root;
        for segment in segments {
            steps.push(segment.clone());
        }

        steps
    }

    /// The path of `segments`, the first half of which is read, and the other one grown.
    fn half_grown(segments: &[Segment]) -> Steps {
        let (first, second) = segments.split_at(segments.len() / 2);

        second
            .iter()
            .fold(read(first), |steps, segment| steps.child(segment.clone()))
    }

    /// The last step of a path that shares the one above it.
    fn last_step(steps: &Steps) -> &Step {
        match steps {
            Steps::Below(step) => step,
            _ => unreachable!("longer than what a path holds itself"),
        }
    }

    /// How a path of given segments is made.
    type Make = fn(&[Segment]) -> Steps;

    /// Every way to make a path, which holds its segments, or shares them, in as many ways.
    const MAKES: [Make; 4] = [read, grown, pushed, half_grown];

    /// The lengths at which the segments of a path come to be held in another way, and some on each side.
    const LENGTHS: [usize; 11] = [0, 1, 2, 3, 4, OWN - 1, OWN, OWN + 1, OWN + 2, 2 * OWN + 1, 100];

    #[test]
    fn a_path_has_the_segments_it_was_made_of_whatever_holds_them() {
        for len in LENGTHS {
            let expected = segments(len);

            for make in MAKES {
                let steps = make(&expected);

                assert_eq!(steps.len(), len);
                assert_eq!(steps.all(), expected);
                assert_eq!(steps.last(), expected.last());
                assert!(steps.upward().eq(expected.iter().rev()), "{len} segments");
                // Gathered once, the segments stay where they are.
                assert!(std::ptr::eq(steps.all(), steps.all()));
            }
        }
    }

    #[test]
    fn a_path_that_grows_shares_the_one_above_it_past_a_few_segments() {
        let shares = |len, make: Make| make(&segments(len)).own().is_none();

        for len in LENGTHS {
            assert_eq!(shares(len, grown), len > OWN, "{len} segments, grown");
            assert_eq!(shares(len, pushed), len > OWN, "{len} segments, pushed");
            assert!(!shares(len, read), "{len} segments, read");
        }

        // Two children of one path share it, and not each other's step.
        let above = grown(&segments(OWN + 1));
        let children = [above.child(Segment::Index(0)), above.child(Segment::Index(0))];
        let steps = children.each_ref().map(last_step);

        assert!(!steps[0].is(steps[1]));
        for step in steps {
            assert!(last_step(step.above()).is(last_step(&above)));
        }
    }

    #[test]
    fn paths_of_the_same_segments_are_equal_and_hash_alike_whatever_holds_them() {
        let hashers = RandomState::new();

        for len in LENGTHS {
            let own = segments(len);
            let made: Vec<Steps> = MAKES.iter().map(|make| make(&own)).collect();

            for (one, other) in made.iter().flat_map(|one| iter::repeat(one).zip(&made)) {
                assert!(one == other, "{len} segments");
                assert_eq!(hashers.hash_one(one), hashers.hash_one(other), "{len} segments");
            }

            // One segment that differs, wherever it is, makes another path, and so does one more or one less.
            for at in 0..len {
                let mut others = own.clone();
                others[at] = Segment::Index(1_000);

                for make in MAKES {
                    let other = make(&others);

                    assert!(
                        made.iter().all(|path| *path != other),
                        "{len} segments, the one at {at}"
                    );
                }
            }

            for other in [len.wrapping_sub(1), len + 1] {
                if other <= len + 1 {
                    let other = grown(&segments(other));

                    assert!(made.iter().all(|path| *path != other), "{len} segments");
                }
            }
        }
    }

    #[test]
    fn a_path_is_found_in_a_set_by_another_that_holds_its_segments_otherwise() {
        let set: HashSet<Steps> = LENGTHS.iter().map(|len| read(&segments(*len))).collect();

        assert_eq!(set.len(), LENGTHS.len());
        for len in LENGTHS {
            assert!(set.contains(&grown(&segments(len))), "{len} segments");
        }
    }

    #[test]
    fn a_prefix_has_the_first_segments_and_shares_them_where_the_path_does() {
        for len in LENGTHS {
            let whole = segments(len);

            for make in MAKES {
                let steps = make(&whole);

                for first in 0..=len {
                    assert!(
                        steps.prefix(first) == read(&whole[..first]),
                        "{first} segments of {len}"
                    );
                }
            }
        }

        // One longer than what a path holds itself is no copy.
        let steps = grown(&segments(OWN + 3));
        let above = steps.prefix(OWN + 2);
        assert!(last_step(last_step(&steps).above()).is(last_step(&above)));
    }

    #[test]
    fn the_last_segment_is_taken_out_of_a_path_until_none_is_left() {
        for len in LENGTHS {
            let whole = segments(len);

            for make in MAKES {
                let mut steps = make(&whole);

                for left in (0..len).rev() {
                    assert!(steps.pop());
                    assert!(steps == read(&whole[..left]), "{left} segments left of {len}");
                }

                assert!(!steps.pop());
                assert_eq!(steps.len(), 0);
            }
        }
    }

    #[test]
    fn a_path_of_any_length_is_dropped_compared_and_gathered_on_a_small_stack() {
        let run = || {
            let long = segments(200_000);
            let (one, other) = (grown(&long), pushed(&long));

            assert!(one == other);
            assert_eq!(one.all().len(), long.len());

            // Each way in which a path may be the last one to hold those above it: from the longest one up,
            // from the shortest one down, and all at once.
            let mut held: VecDeque<Steps> = (0..long.len()).step_by(1_000).map(|len| one.prefix(len)).collect();
            drop(one);
            while let Some(longest) = held.pop_back() {
                drop(longest);
                drop(held.pop_front());
            }

            drop(other);
        };

        std::thread::Builder::new()
            .stack_size(1 << 17)
            .spawn(run)
            .unwrap()
            .join()
            .unwrap();
    }
}
