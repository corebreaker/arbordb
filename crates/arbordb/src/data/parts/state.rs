//! [`State`] - the parts of a container as they come, then its bytes.
//!
//! A container starts at the first of three stages, and only ever goes on to a later one.
//!
//! **No tree.** Each function wrote one scalar, in the place of its own part, or nothing.
//! `told` has all that the container holds.
//!
//! **A tree beside the parts told.** A function made another access, which went to the tree.
//! In an object, the tree has what the functions wrote there, and `told` all the rest: no name is in both.
//! In a list, where a vnode is found by its index, each of the two counts what the other one holds:
//! the tree has a `Null` leaf for each part told, put there before each access (`make_up`),
//! and `told` a part for each element of the tree, once the function ended (`count_built`).
//!
//! **A whole tree.** It has all that the container holds, and `told` nothing (`complete`).
//! Either a function asked for the container itself, or for a part told, be it the scalar that it had just written.
//! Or a part that its own type writes had no place (`is_vacant`):
//! something stood there already, or, in a list, the element before it was missing.
//!
//! Once a part could not be stored, no other function runs, and the container is refused for that first error.
//!
//! At each stage, a function is answered as it would be at the last one,
//! where the tree is what the `store` of the container would have built by then.
//! `tests/functions_of_fields.rs` compares the two, and what is stored in the end, over scripts drawn at random.
//! Any change here goes by that test: give it more `ROUNDS` to look further.

use std::mem;

use smallvec::SmallVec;

use super::part::{Made, Part, Told};
use crate::{
    access::{MemTree, Tree, Writer},
    codec::{Depth, NodeEncoder},
    data::Scalar,
    error::{AdbError, AdbResult},
    path::{Segment, VPath},
};

/// How many segments of a path take less time to look at than the path takes to follow.
const SHORT: usize = 8;

/// The parts of a container, as they come.
pub(super) struct State<'t> {
    /// Each part told, with its name: in the order of the names in an object,
    /// and in that of the elements in a list, which have none.
    told:    SmallVec<(&'t str, Part<'t>), 8>,
    /// The scalars that functions wrote, each in the place of its part: a `store` rarely writes anything else.
    /// The first one alone stands in place, since the parts of a container are on the stack while they are written:
    /// with room for two, a step down a value would take more of it
    /// than [`max_depth`](crate::ArborDbBuilder::max_depth) tells.
    scalars: SmallVec<Scalar, 1>,
    /// All else that functions wrote, in a container of the same kind.
    /// In a list, a `Null` leaf stands there for each part told, for what follows to have its index.
    tree:    Option<Box<MemTree>>,
    /// The name of the part that a function is to write, until that one makes an access: none if something stands
    /// there.
    own:     Option<&'t str>,
    /// The first error.
    failed:  Option<Box<AdbError>>,
    /// Where the container stands.
    depth:   Depth,
    /// How many parts came, whatever each of them wrote.
    count:   usize,
    /// Whether the container is a list.
    list:    bool,
    /// Whether the tree holds all the parts: the last of the three stages.
    whole:   bool,
}

impl<'t> State<'t> {
    /// A container at `depth`, no part of which has come: a list when `list`, otherwise an object.
    // Built where it stays: a copy of it would cost more than all that it does for a small struct.
    #[inline(always)]
    pub(super) fn new(depth: Depth, list: bool) -> Self {
        Self {
            told: SmallVec::new(),
            scalars: SmallVec::new(),
            tree: None,
            own: None,
            failed: if depth.is_allowed() { None } else { no_room(depth) },
            depth,
            count: 0,
            list,
            whole: false,
        }
    }

    /// Where the container stands.
    pub(super) fn depth(&self) -> Depth {
        self.depth
    }

    /// Whether the container is a list.
    pub(super) fn is_list(&self) -> bool {
        self.list
    }

    /// Whether the tree holds all the parts.
    pub(super) fn is_whole(&self) -> bool {
        self.whole
    }

    /// Whether a part could not be stored.
    pub(super) fn has_failed(&self) -> bool {
        self.failed.is_some()
    }

    /// Takes the next part, which its type writes, at `name` in an object.
    pub(super) fn tell(&mut self, name: &'t str, value: &'t dyn Told) {
        let position = self.next();

        if self.is_vacant(name, position) {
            self.push(name, Part::Told(value));
        } else {
            self.build(name, position, value);
        }
    }

    /// Begins the next part, which a function is to write, at `name` in an object, and returns the path to give it.
    /// There is none once a part could not be stored: no function runs then.
    #[inline]
    pub(super) fn begin(&mut self, name: &'t str) -> Option<VPath> {
        let position = self.next();

        if self.failed.is_some() {
            return None;
        }

        self.own = self.is_vacant(name, position).then_some(name);

        Some(place(self.list, name, position))
    }

    /// Ends what a function wrote, which returned `stored`.
    #[inline]
    pub(super) fn end(&mut self, stored: AdbResult<()>) {
        self.own = None;

        match stored {
            Err(error) => self.fail(error),
            Ok(()) if self.list && self.tree.is_some() => self.count_built(),
            Ok(()) => {}
        }
    }

    /// Writes `scalar` at `at`.
    pub(super) fn put_scalar(&mut self, at: &VPath, scalar: Scalar) -> AdbResult<()> {
        // Most of the functions write one scalar, in the place of their part: it takes no tree.
        if let Some(name) = self.own_at(at) {
            self.depth.below(1).check()?;
            self.own = None;

            let number = self.scalars.len() as u32;
            self.scalars.push(scalar);
            self.push(name, Part::Made(Made::Scalar(number)));

            return Ok(());
        }

        self.reach(at)?.put_scalar(at, scalar)
    }

    /// The tree, where an access at `at` finds what it would in the whole container, as its `store` builds it.
    pub(super) fn reach(&mut self, at: &VPath) -> AdbResult<&MemTree> {
        self.own = None;

        if !self.whole {
            if self.asks_for_told(at) {
                self.complete()?;
            } else if self.list {
                let len = self.told.len();
                make_up(self.tree(), len)?;
            }
        }

        Ok(self.tree())
    }

    /// Writes the bytes of the container, each part of which has come, and returns the offset of its vnode.
    pub(super) fn encode(&mut self, enc: &mut NodeEncoder) -> AdbResult<u32> {
        if self.failed.is_some() || self.whole {
            return self.encode_whole(enc);
        }

        enc.begin()?;
        if self.tree.is_some() && !self.list {
            self.place_built();
        }
        self.encode_each(enc)?;

        Ok(self.encode_container(enc))
    }

    /// The position of the next part, which comes.
    fn next(&mut self) -> usize {
        self.count += 1;

        self.count - 1
    }

    /// Whether the part named `name`, or at `position` in a list, may be told:
    /// nothing that a function wrote stands in its place, and no element lacks before it.
    fn is_vacant(&self, name: &str, position: usize) -> bool {
        if self.whole {
            return false;
        }

        if self.list {
            return self.told.len() == position;
        }

        self.tree.as_ref().is_none_or(|tree| !tree.holds(name))
    }

    /// Adds `part` to those told, at `name` in an object.
    fn push(&mut self, name: &'t str, part: Part<'t>) {
        match self.told.last() {
            Some((last, _)) if !self.list && name < *last => {
                let at = self.told.partition_point(|(held, _)| *held < name);
                self.told.insert(at, (name, part));
            }
            _ => self.told.push((name, part)),
        }
    }

    /// Stores in the tree a part that may not be told, with all those before it:
    /// the tree answers for what stands in its place, as it would if the container were built whole.
    #[cold]
    fn build(&mut self, name: &str, position: usize, value: &dyn Told) {
        if self.failed.is_some() {
            return;
        }

        let at = place(self.list, name, position);
        let built = self.complete().and_then(|()| value.build(self.tree(), &at));
        self.end(built);
    }

    /// Keeps `error`, unless another one came first.
    #[cold]
    fn fail(&mut self, error: AdbError) {
        self.failed.get_or_insert_with(|| Box::new(error));
    }

    /// Has each element that a function left in the tree, past those told, stand for a part.
    #[inline(never)]
    fn count_built(&mut self) {
        if let Some(tree) = self.tree.as_ref().filter(|_| !self.whole) {
            for _ in self.told.len()..tree.len() {
                self.told.push(("", Part::Made(Made::Built)));
            }
        }
    }

    /// What functions wrote, in a container that holds nothing at first.
    fn tree(&mut self) -> &MemTree {
        let (depth, list) = (self.depth, self.list);

        self.tree
            .get_or_insert_with(|| Box::new(MemTree::of_container(depth, list)))
    }

    /// The name of the part that a function is to write, if `at` leads there.
    fn own_at(&self, at: &VPath) -> Option<&'t str> {
        let name = self.own?;
        let leads_there = match at.segment(0) {
            Some(Segment::Name(held)) => !self.list && held == name,
            Some(Segment::Index(index)) => self.list && *index == self.told.len() as u64,
            None => false,
        };

        (leads_there && at.len() == 1).then_some(name)
    }

    /// Whether `at` leads to a part told, or to the container that holds them all.
    fn asks_for_told(&self, at: &VPath) -> bool {
        // The first segment of a long path takes long to reach, but the path remembers where it led in the tree.
        if at.len() > SHORT && self.tree.as_ref().is_some_and(|tree| tree.leads_below(at)) {
            return false;
        }

        match at.segment(0) {
            Some(Segment::Name(name)) if !self.list => self
                .told
                .binary_search_by_key(&name.as_str(), |(held, _)| *held)
                .is_ok(),
            Some(Segment::Index(index)) if self.list => *index < self.told.len() as u64,
            Some(_) => false,
            None => true,
        }
    }

    /// Stores in the tree each part told.
    fn complete(&mut self) -> AdbResult<()> {
        if mem::replace(&mut self.whole, true) {
            return Ok(());
        }

        let (told, scalars, list) = (mem::take(&mut self.told), mem::take(&mut self.scalars), self.list);
        let tree = self.tree();
        let build = |tree: &MemTree| {
            told.iter().enumerate().try_for_each(|(index, (name, part))| {
                let at = place(list, name, index);

                match part {
                    Part::Told(value) => value.build(tree, &at),
                    Part::Made(Made::Scalar(number)) => tree.put_scalar(&at, scalars[*number as usize].clone()),
                    Part::Made(_) => Ok(()),
                }
            })
        };

        let built = if list {
            // Each part takes the place of the leaf that stood for it, if any.
            tree.editing(build)
        } else {
            build(tree)
        };

        // The container is refused for the error of the part, not for that of the function which found it out.
        built.map_err(|error| {
            self.fail(error);

            AdbError::CannotAccess(String::from("a field before this one could not be stored"))
        })
    }

    /// Has each field of the tree take its place among the parts told, in the order of the names,
    /// but with none: the tree holds it.
    #[inline(never)]
    fn place_built(&mut self) {
        let tree = self.tree.as_mut().map(|tree| tree.tree());

        let mut next = 0;
        for (name, _) in tree.map(Tree::children).unwrap_or_default() {
            next += self.told[next..].partition_point(|(told, _)| *told < name);
            self.told.insert(next, ("", Part::Made(Made::Built)));
            next += 1;
        }
    }

    /// Writes each part, in order, for its offset to stand in its place.
    fn encode_each(&mut self, enc: &mut NodeEncoder) -> AdbResult<()> {
        let tree = self.tree.as_mut().map(|tree| tree.tree());
        let mut built = tree.map(Tree::children).unwrap_or_default();

        for (_, part) in &mut self.told {
            // A list in the tree has a vnode for each part, and an object for each of those that it holds alone.
            let child = if self.list || part.is_built() {
                built.next()
            } else {
                None
            };

            let encoded = match (&*part, child, tree) {
                (Part::Told(value), ..) => value.encode(enc),
                (Part::Made(Made::Scalar(number)), ..) => enc.leaf(&self.scalars[*number as usize]),
                (_, Some((_, child)), Some(tree)) => tree.encode_child(child, enc),
                _ => unreachable!("the tree holds what a function built"),
            };
            *part = Part::Made(Made::Written(encoded?));
        }

        Ok(())
    }

    /// Writes the container, each part of which is written.
    #[inline(never)]
    fn encode_container(&mut self, enc: &mut NodeEncoder) -> u32 {
        let told = &self.told;

        match &mut self.tree {
            _ if self.list => enc.list_of(told.iter().map(|(_, part)| part.offset())),
            None => enc.object_of(told.iter().map(|(name, part)| (*name, part.offset()))),
            Some(tree) => {
                let mut built = tree.tree().children();

                enc.object_of(told.iter().map(move |(name, part)| {
                    let name = if name.is_empty() {
                        built.next().map_or("", |(name, _)| name)
                    } else {
                        name
                    };

                    (name, part.offset())
                }))
            }
        }
    }

    /// Writes the container that the tree holds whole, or refuses it for the first error.
    #[inline(never)]
    fn encode_whole(&mut self, enc: &mut NodeEncoder) -> AdbResult<u32> {
        match self.failed.take() {
            Some(error) => Ok(enc.refuse(*error)),
            None => self.tree().encode(enc),
        }
    }
}

/// The error of a container that stands at `depth`, too deep for the database to take it.
#[cold]
fn no_room(depth: Depth) -> Option<Box<AdbError>> {
    depth.check().err().map(Box::new)
}

/// The path from a container, a list or not, to its part named `name`, or at `position`.
fn place(list: bool, name: &str, position: usize) -> VPath {
    if list {
        VPath::root().child_index(position as u64)
    } else {
        VPath::root().child_name(name)
    }
}

/// Has the list at the root of `tree` hold `len` elements at least, a `Null` leaf in place of each that it lacks.
fn make_up(tree: &MemTree, len: usize) -> AdbResult<()> {
    (tree.len()..len).try_for_each(|index| tree.put_scalar(&place(true, "", index), Scalar::Null))
}
