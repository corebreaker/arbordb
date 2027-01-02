//! [`Tree`] — a value in memory that writes edit, one vnode at a time.
//!
//! A `store` writes a value through a [`Writer`](super::Writer), each vnode at its path from the root:
//! a value in memory ([`MemTree`](super::MemTree)), whether built or edited, takes them in a tree,
//! and so does the draft of a file's entry ([`Draft`](crate::txn::Draft)), in that of the value that the file holds.
//! The cursor of a file ([`MutCursor`](super::MutCursor)) makes each of its structural writes in such a tree as well,
//! and grafts there the one that an operation of an accessor built.
//!
//! A tree holds its containers side by side, each at a number, by which the one above names it,
//! where a [`Value`] holds them one in the other.
//! A path that was followed down to a container so remembers its number,
//! and those that go on below it start from there ([`VPath::follow`]):
//! each write takes the same time, however deep its vnode stands.
//! A scalar stands in the container that holds it: no path goes on below one.
//!
//! What a path remembers must stay true through the writes that come after:
//! - a container keeps its number for as long as it stands, and no other one takes it after that: for the paths that
//!   remember it, it stands no more. The root alone leaves its number to the vnode that takes its place: each path
//!   starts from there, and none remembers it;
//! - the elements of a list each take another index once one before them is removed, or once they make room for one:
//!   the paths then forget all that they remember of the tree, whose id changes ([`TreeId`]).

use std::{
    collections::{btree_map, BTreeMap},
    convert::Infallible,
    mem,
    slice,
};

use smallvec::SmallVec;
use smol_str::SmolStr;

use super::{unexpected::stopped, Reader};
use crate::{
    codec::{capacity, ArchivedNode, Depth, Layout, NodeEncoder, Unread, ValueBlob},
    data::Scalar,
    error::{AdbError, AdbResult},
    path::{position, Arrival, Segment, TreeId, TreeIds, VPath, Vnodes},
    value::Value,
    vnode::NodeKind,
};

/// A value in memory that writes edit.
pub(crate) struct Tree {
    /// The containers, each at its number, or `None` for one that was removed.
    /// The root has a number as well, be it a scalar.
    vnodes: SmallVec<Option<Vnode>, 8>,
    /// The number of the root.
    root:   u32,
    /// Where the root stands, and so how deep a write may go.
    depth:  Depth,
    /// How many times an edit had a path lead to another vnode than the one that it may remember.
    shifts: u64,
    /// What the paths remember the numbers of the containers by, after each of these edits.
    ids:    TreeIds,
}

/// A vnode of a [`Tree`], out of the container that holds it.
pub(crate) enum Vnode {
    /// A scalar.
    Leaf(Scalar),
    /// A list: its elements, in order.
    List(Vec<Child>),
    /// An object: its fields, by name.
    Object(BTreeMap<SmolStr, Child>),
}

/// A vnode of a [`Tree`], where the container above holds it.
pub(crate) enum Child {
    /// A scalar.
    Leaf(Scalar),
    /// A container, by its number.
    Container(u32),
}

/// What a container of a [`Tree`] holds, one after the other, each with its name: an empty one in a list.
#[derive(Clone)]
pub(crate) enum Children<'t> {
    /// The fields of an object, in the order of their names.
    Fields(btree_map::Iter<'t, SmolStr, Child>),
    /// The elements of a list, in order.
    Elements(slice::Iter<'t, Child>),
}

impl Default for Children<'_> {
    fn default() -> Self {
        Self::Elements([].iter())
    }
}

impl<'t> Iterator for Children<'t> {
    type Item = (&'t str, &'t Child);

    fn next(&mut self) -> Option<Self::Item> {
        match self {
            Self::Fields(fields) => fields.next().map(|(name, child)| (name.as_str(), child)),
            Self::Elements(elements) => elements.next().map(|child| ("", child)),
        }
    }
}

/// A vnode of a [`Tree`], wherever it stands.
#[derive(Clone, Copy)]
enum View<'a> {
    /// A scalar.
    Leaf(&'a Scalar),
    /// A list: its elements, in order.
    List(&'a [Child]),
    /// An object: its fields, by name.
    Object(&'a BTreeMap<SmolStr, Child>),
}

/// Where a path leads in a [`Tree`], for a write to put a vnode there.
#[derive(Clone, Copy)]
pub(crate) struct Reached {
    /// The last container on the way to the vnode at that path, that vnode excepted, or the root for that of the root.
    above: Arrival,
    /// The kind of the vnode at that path, if there is one.
    found: Option<NodeKind>,
}

impl Reached {
    /// The kind of the vnode at the path, if there is one.
    pub(crate) fn found(self) -> Option<NodeKind> {
        self.found
    }
}

impl View<'_> {
    /// Its kind.
    fn kind(self) -> NodeKind {
        match self {
            Self::Leaf(_) => NodeKind::Leaf,
            Self::List(_) => NodeKind::List,
            Self::Object(_) => NodeKind::Object,
        }
    }
}

impl Vnode {
    /// An empty container: a list when `list`, otherwise an object.
    pub(crate) fn container(list: bool) -> Self {
        if list {
            Self::List(Vec::new())
        } else {
            Self::Object(BTreeMap::new())
        }
    }

    /// Its kind.
    pub(crate) fn kind(&self) -> NodeKind {
        self.view().kind()
    }

    /// The vnode, for a read.
    #[inline]
    fn view(&self) -> View<'_> {
        match self {
            Self::Leaf(scalar) => View::Leaf(scalar),
            Self::List(elements) => View::List(elements),
            Self::Object(fields) => View::Object(fields),
        }
    }

    /// The child that `segment` leads to, if any.
    #[inline]
    fn child(&self, segment: &Segment) -> Option<&Child> {
        match (self, segment) {
            (Self::Object(fields), Segment::Name(name)) => fields.get(name.as_str()),
            (Self::List(elements), Segment::Index(index)) => elements.get(position(*index)),
            _ => None,
        }
    }

    /// Whether it has room for a new child where `segment` leads.
    fn has_room(&self, segment: &Segment) -> bool {
        match (self, segment) {
            (Self::Object(_), Segment::Name(_)) => true,
            (Self::List(elements), Segment::Index(index)) => *index == elements.len() as u64,
            _ => false,
        }
    }

    /// A container that holds `child` alone, where `segment` leads.
    fn around(child: Child, segment: &Segment) -> Self {
        match segment {
            Segment::Name(name) => Self::Object(BTreeMap::from([(name.clone(), child)])),
            Segment::Index(_) => Self::List(vec![child]),
        }
    }

    /// The same vnode, where each container that it holds has a number greater by `shift`.
    fn renumbered(mut self, shift: u32) -> Self {
        let renumber = |child: &mut Child| {
            if let Child::Container(number) = child {
                *number += shift;
            }
        };

        match &mut self {
            Self::Leaf(_) => {}
            Self::List(elements) => elements.iter_mut().for_each(renumber),
            Self::Object(fields) => fields.values_mut().for_each(renumber),
        }

        self
    }

    /// Adds to `numbers` those of the containers that it holds.
    fn containers(&self, numbers: &mut SmallVec<u32, 8>) {
        let add = |child: &Child| {
            if let Child::Container(number) = child {
                numbers.push(*number);
            }
        };

        match self {
            Self::Leaf(_) => {}
            Self::List(elements) => elements.iter().for_each(add),
            Self::Object(fields) => fields.values().for_each(add),
        }
    }
}

impl Tree {
    /// A tree with no vnode yet, whose root is to stand at `depth`.
    fn bare(depth: Depth) -> Self {
        Self {
            vnodes: SmallVec::new(),
            root: 0,
            depth,
            shifts: 0,
            ids: TreeIds::default(),
        }
    }

    /// The tree of an empty object, which stands at `depth`.
    pub(crate) fn new(depth: Depth) -> Self {
        Self::of_container(depth, false)
    }

    /// The tree of an empty container, which stands at `depth`.
    pub(crate) fn of_container(depth: Depth, list: bool) -> Self {
        let mut tree = Self::bare(depth);
        tree.root = tree.add(Vnode::container(list));

        tree
    }

    /// The tree of the stored value whose root vnode is `root`.
    /// It fails, as [`ArchivedNode::to_value`] does, where the value cannot be read whole.
    pub(crate) fn read(root: ArchivedNode<'_>) -> AdbResult<Self> {
        let mut tree = Self::bare(root.depth());
        let root = tree.add_stored(root, &Unread::new(root.blob_len()))?;

        Ok(tree.rooted(root))
    }

    /// The tree of `value`, whose root stands at `depth`: it holds the whole of it,
    /// even what stands deeper than a vnode may, which neither a read nor a write of the tree then reaches.
    pub(crate) fn of(value: Value, depth: Depth) -> Self {
        let mut tree = Self::bare(depth);
        let root = tree.add_value(value);

        tree.rooted(root)
    }

    /// The same tree, with `root` for its root, which it holds already where that is a container.
    fn rooted(mut self, root: Child) -> Self {
        self.root = match root {
            Child::Leaf(scalar) => self.add(Vnode::Leaf(scalar)),
            Child::Container(number) => number,
        };

        self
    }

    /// The same tree, no vnode of which is read or written more than `max_depth` steps below its root.
    pub(crate) fn with_max_depth(self, max_depth: u32) -> Self {
        Self {
            depth: Depth::root(max_depth),
            ..self
        }
    }

    /// The vnode of a value in memory, for a container to hold, once each container below it is added.
    ///
    /// No limit stops it on the way down, on purpose: the tree holds the whole value,
    /// and leaves it to its reads and its writes to refuse what stands too deep.
    /// It calls itself at each step, as the clone of a value does, and takes more of the stack than that:
    /// a value too deep for the stack of its thread is left to its owner.
    /// So it is on the way back, through [`value_of`](Self::value_of) and [`copy_of`](Self::copy_of).
    fn add_value(&mut self, value: Value) -> Child {
        let container = match value {
            Value::Leaf(scalar) => return Child::Leaf(scalar),
            Value::List(elements) => {
                let elements = elements.into_iter().map(|element| self.add_value(element));

                Vnode::List(elements.collect())
            }
            Value::Node(fields) => {
                let fields = fields
                    .into_iter()
                    .map(|(name, field)| (SmolStr::from(name), self.add_value(field)));

                Vnode::Object(fields.collect())
            }
        };

        Child::Container(self.add(container))
    }

    /// The vnode of a stored value, for a container to hold, once each container below it is added,
    /// on a walk that may still read `unread`.
    fn add_stored<'a>(&mut self, node: ArchivedNode<'a>, unread: &Unread<'a>) -> AdbResult<Child> {
        let container = match node.kind()? {
            NodeKind::Leaf => return node.scalar(unread).map(Child::Leaf),
            NodeKind::List => {
                let mut stored = node.elements();
                stored.open(unread)?;

                let mut elements = Vec::with_capacity(capacity::<Child>(stored.len()));
                for element in &mut stored {
                    elements.push(self.add_stored(element?, unread)?);
                }

                Vnode::List(elements)
            }
            NodeKind::Object => {
                let mut stored = node.fields(unread);
                stored.open()?;

                let mut fields = BTreeMap::new();
                for field in &mut stored {
                    let (name, child) = field?;
                    fields.insert(SmolStr::from(name), self.add_stored(child, unread)?);
                }

                Vnode::Object(fields)
            }
        };

        Ok(Child::Container(self.add(container)))
    }

    /// Adds `vnode`, which no container names yet, and returns its number.
    fn add(&mut self, vnode: Vnode) -> u32 {
        debug_assert!(
            self.vnodes.len() < u32::MAX as usize,
            "the containers of a value outnumber the offsets of its blob"
        );

        self.vnodes.push(Some(vnode));

        (self.vnodes.len() - 1) as u32
    }

    /// The vnode at `number`, which a container names, or a path leads to: it stands.
    #[inline]
    fn vnode(&self, number: u32) -> &Vnode {
        self.vnodes[number as usize].as_ref().expect("a vnode that stands")
    }

    /// [`vnode`](Self::vnode), for a write.
    #[inline]
    fn vnode_mut(&mut self, number: u32) -> &mut Vnode {
        self.vnodes[number as usize].as_mut().expect("a vnode that stands")
    }

    /// Takes the vnode at `number`, which stands, out of the tree, where each container that it holds still stands.
    fn taken(&mut self, number: u32) -> Vnode {
        self.vnodes[number as usize].take().expect("a vnode that stands")
    }

    /// The vnode that a container holds as `child`.
    #[inline]
    fn view<'a>(&'a self, child: &'a Child) -> View<'a> {
        match child {
            Child::Leaf(scalar) => View::Leaf(scalar),
            Child::Container(number) => self.vnode(*number).view(),
        }
    }

    /// Follows `at` down to the last container on the way to its vnode, that vnode excepted:
    /// the one that holds it, or that would.
    #[inline]
    fn above(&self, at: &VPath) -> Arrival {
        let Ok(arrival) = at.follow_above(self);

        arrival
    }

    /// The vnode at `at`, if there is one, where [`above`](Self::above) has just led to `above`.
    #[inline]
    fn held(&self, at: &VPath, above: Arrival) -> Option<View<'_>> {
        let container = self.vnode(above.vnode);

        match at.last() {
            None => Some(container.view()),
            Some(last) if above.steps + 1 == at.len() => container.child(last).map(|child| self.view(child)),
            Some(_) => None,
        }
    }

    /// Where `at` leads, for [`put`](Self::put) to put a vnode there.
    #[inline]
    pub(crate) fn reach(&self, at: &VPath) -> Reached {
        let above = self.above(at);

        Reached {
            above,
            found: self.held(at, above).map(View::kind),
        }
    }

    /// Puts `vnode` at `at`, where [`reach`](Self::reach) has just led to `reached`:
    /// in place of the vnode there, with all that it held, or as a new one, in the containers that lacked on the way.
    /// The containers that it holds, if any, have their numbers here already.
    ///
    /// It fails as [`Value::try_set_value`] does where the value has no room for a vnode there, and changes nothing.
    pub(crate) fn put(&mut self, at: &VPath, reached: Reached, vnode: Vnode) -> AdbResult<()> {
        self.depth.below(at.len()).check()?;

        let above = reached.above;
        let given = self.vnodes.len();

        let put = match at.last() {
            // Most of the vnodes that a `store` writes stand in a container that it has just written.
            Some(last) if above.steps + 1 == at.len() => {
                let child = self.take_in(vnode);

                self.hold(at, above, last, child)
            }
            _ => self.put_apart(at, above, vnode),
        };

        // A refused vnode gives back the numbers that it took.
        if put.is_err() {
            self.vnodes.truncate(given);
        }

        put
    }

    /// Puts `vnode` at `at`, as [`put`](Self::put) does, where that is the root,
    /// or where containers lack below the one that `above` led to: each is made around the next one.
    #[inline(never)]
    fn put_apart(&mut self, at: &VPath, above: Arrival, vnode: Vnode) -> AdbResult<()> {
        // The segments left, from the last one up: none for the root, two at least where containers lack.
        let left: SmallVec<&Segment, 4> = at.upward().take(at.len() - above.steps).collect();
        let Some((first, lacking)) = left.split_last() else {
            let replaced = mem::replace(self.vnode_mut(above.vnode), vnode);
            self.forget(replaced);

            return Ok(());
        };

        self.check_lacking(at, above, first, lacking)?;

        let child = lacking.iter().fold(self.take_in(vnode), |child, segment| {
            self.take_in(Vnode::around(child, segment))
        });

        self.hold(at, above, first, child)
    }

    /// Checks that nothing stands in the way of the containers that lack below the one that `above` led to,
    /// which `first` leads to, then the segments `lacking`, given from the last one up.
    fn check_lacking(&self, at: &VPath, above: Arrival, first: &Segment, lacking: &[&Segment]) -> AdbResult<()> {
        let container = self.vnode(above.vnode);

        // What stands there is a leaf: the path would have led through a container.
        if let (Some(_), Some(next)) = (container.child(first), lacking.last()) {
            return Err(AdbError::UnexpectedNode {
                path:     at.prefix(above.steps + 1),
                expected: NodeKind::container_of(next).as_str(),
                found:    NodeKind::Leaf.as_str(),
            });
        }

        // A list that lacks holds nothing yet: it has room for its first element alone.
        let past = lacking
            .iter()
            .rev()
            .enumerate()
            .find_map(|(further, segment)| match segment {
                Segment::Index(index @ 1..) => Some((further, *index)),
                _ => None,
            });

        match past {
            Some((further, index)) if container.has_room(first) => Err(AdbError::IndexOutOfRange {
                path: at.prefix(above.steps + further + 2),
                index,
                len: 0,
            }),
            _ => Ok(()),
        }
    }

    /// Takes `vnode` into the tree, for a container to hold: a scalar stands there itself, a container by its number.
    #[inline]
    fn take_in(&mut self, vnode: Vnode) -> Child {
        match vnode {
            Vnode::Leaf(scalar) => Child::Leaf(scalar),
            container => Child::Container(self.add(container)),
        }
    }

    /// Has the container that `above` led to hold `child` where `segment`, the next one of `at`, leads:
    /// in place of the vnode there, which leaves the tree, or as a new one.
    #[inline]
    fn hold(&mut self, at: &VPath, above: Arrival, segment: &Segment, child: Child) -> AdbResult<()> {
        let replaced = match (self.vnode_mut(above.vnode), segment) {
            (Vnode::Object(fields), Segment::Name(name)) => fields.insert(name.clone(), child),
            (Vnode::List(elements), Segment::Index(index)) if *index < elements.len() as u64 => {
                Some(mem::replace(&mut elements[position(*index)], child))
            }
            (Vnode::List(elements), Segment::Index(index)) if *index == elements.len() as u64 => {
                elements.push(child);

                None
            }
            _ => return Err(self.no_room(at, above, segment)),
        };

        if let Some(Child::Container(replaced)) = replaced {
            self.take_out(replaced);
        }

        Ok(())
    }

    /// Why the container that `above` led to has no room where `segment`, the next one of `at`, leads.
    #[cold]
    fn no_room(&self, at: &VPath, above: Arrival, segment: &Segment) -> AdbError {
        match (self.vnode(above.vnode), segment) {
            (Vnode::List(elements), Segment::Index(index)) => AdbError::IndexOutOfRange {
                path:  at.prefix(above.steps + 1),
                index: *index,
                len:   elements.len() as u64,
            },
            (container, segment) => AdbError::UnexpectedNode {
                path:     at.prefix(above.steps),
                expected: NodeKind::container_of(segment).as_str(),
                found:    container.kind().as_str(),
            },
        }
    }

    /// Puts the value of `built` at `at`, as [`put`](Self::put) does a vnode.
    /// It was built to stand there, so that no vnode of it is deeper than the database takes a value.
    pub(crate) fn graft(&mut self, at: &VPath, mut built: Self) -> AdbResult<()> {
        let root = mem::replace(built.vnode_mut(built.root), Vnode::Leaf(Scalar::Null));

        // Its containers take the numbers that come next here, in the same order.
        let given = self.vnodes.len();
        let shift = given as u32;
        let containers = built.vnodes.into_iter();
        self.vnodes
            .extend(containers.map(|vnode| Some(vnode?.renumbered(shift))));

        let put = self.put(at, self.reach(at), root.renumbered(shift));
        if put.is_err() {
            self.vnodes.truncate(given);
        }

        put
    }

    /// Takes the scalar out of a value that is a leaf alone.
    pub(crate) fn take_leaf(&mut self) -> Option<Scalar> {
        match self.vnode_mut(self.root) {
            Vnode::Leaf(scalar) => Some(mem::replace(scalar, Scalar::Null)),
            _ => None,
        }
    }

    /// Removes the vnode at `at`, with all that it holds, and returns whether there was one.
    /// The root gives way to a `Null` leaf, as [`Value::remove_value`] has it.
    pub(crate) fn remove(&mut self, at: &VPath) -> bool {
        let Some(last) = at.last() else {
            // The numbers are given anew, from the first one: the paths forget those that they remember.
            self.vnodes.clear();
            self.root = self.add(Vnode::Leaf(Scalar::Null));
            self.shifts += 1;

            return true;
        };

        let above = self.above(at);
        if above.steps + 1 < at.len() {
            return false;
        }

        let removed = match (self.vnode_mut(above.vnode), last) {
            (Vnode::Object(fields), Segment::Name(name)) => fields.remove(name.as_str()),
            (Vnode::List(elements), Segment::Index(index)) if *index < elements.len() as u64 => {
                let removed = elements.remove(position(*index));

                // Each element after it now stands one index before the one by which a path remembers it.
                if *index < elements.len() as u64 {
                    self.shifts += 1;
                }

                Some(removed)
            }
            _ => None,
        };

        if let Some(Child::Container(number)) = removed {
            self.take_out(number);
        }

        removed.is_some()
    }

    /// Has the element of a list at `at` and those after it take one place further, with all that they hold,
    /// and leaves a `Null` leaf at `at`. Where no element stands there, it does nothing.
    pub(crate) fn make_room(&mut self, at: &VPath) {
        let above = self.above(at);

        if above.steps + 1 == at.len()
            && let (Vnode::List(elements), Some(Segment::Index(index))) = (self.vnode_mut(above.vnode), at.last())
            && *index < elements.len() as u64
        {
            elements.insert(position(*index), Child::Leaf(Scalar::Null));

            // Each of them now stands one index after the one by which a path remembers it.
            self.shifts += 1;
        }
    }

    /// Takes the container at `number`, which no other one names any more, out of the tree, with all that it holds.
    fn take_out(&mut self, number: u32) {
        let container = self.taken(number);

        self.forget(container);
    }

    /// Takes out of the tree each container that `vnode` holds, which stands in the tree no more.
    fn forget(&mut self, vnode: Vnode) {
        let mut left = SmallVec::new();
        vnode.containers(&mut left);

        while let Some(number) = left.pop() {
            self.taken(number).containers(&mut left);
        }
    }

    /// The bytes that store the value, laid out as `layout`.
    pub(crate) fn blob(&self, layout: Layout) -> AdbResult<ValueBlob> {
        NodeEncoder::blob(layout, self.depth, |enc| self.encode(enc))
    }

    /// Emits the value into `enc`, and returns the offset of its root:
    /// the same bytes as [`NodeEncoder::value`] writes for the same value.
    pub(crate) fn encode(&self, enc: &mut NodeEncoder) -> AdbResult<u32> {
        self.encode_from(self.vnode(self.root), enc)
    }

    /// Emits `vnode`, what it holds first, and returns its offset.
    fn encode_from(&self, vnode: &Vnode, enc: &mut NodeEncoder) -> AdbResult<u32> {
        match vnode {
            Vnode::Leaf(scalar) => enc.leaf(scalar),
            Vnode::List(elements) => {
                enc.begin()?;

                let mut children = Vec::with_capacity(elements.len());
                for element in elements {
                    children.push(self.encode_child(element, enc)?);
                }

                Ok(enc.list(&children))
            }
            Vnode::Object(fields) => {
                enc.begin()?;

                // A `BTreeMap` iterates name-sorted, exactly what `object` requires.
                let mut entries: Vec<(&str, u32)> = Vec::with_capacity(fields.len());
                for (name, field) in fields {
                    let offset = self.encode_child(field, enc)?;
                    entries.push((name.as_str(), offset));
                }

                Ok(enc.object(&entries))
            }
        }
    }

    /// Emits the vnode that a container holds as `child`, and returns its offset:
    /// a scalar at once, for which [`encode_from`](Self::encode_from) would be one more call.
    #[inline]
    pub(crate) fn encode_child(&self, child: &Child, enc: &mut NodeEncoder) -> AdbResult<u32> {
        match child {
            Child::Leaf(scalar) => enc.leaf(scalar),
            Child::Container(number) => self.encode_from(self.vnode(*number), enc),
        }
    }

    /// How many vnodes the container at the root holds.
    pub(crate) fn len(&self) -> usize {
        match self.vnode(self.root) {
            Vnode::Object(fields) => fields.len(),
            Vnode::List(elements) => elements.len(),
            Vnode::Leaf(_) => 0,
        }
    }

    /// What the container at the root holds, in order.
    pub(crate) fn children(&self) -> Children<'_> {
        match self.vnode(self.root) {
            Vnode::Object(fields) => Children::Fields(fields.iter()),
            Vnode::List(elements) => Children::Elements(elements.iter()),
            Vnode::Leaf(_) => Children::default(),
        }
    }

    /// Whether the object at the root has a field named `name`.
    pub(crate) fn holds(&self, name: &str) -> bool {
        matches!(self.vnode(self.root), Vnode::Object(fields) if fields.contains_key(name))
    }

    /// Whether `at` leads through a container that the one at the root holds.
    pub(crate) fn leads_below(&self, at: &VPath) -> bool {
        self.above(at).steps > 0
    }

    /// Whether `node`, a vnode of a stored value, holds the value of this tree:
    /// a vnode of the same kind at each place, each list holding the same elements in the same order,
    /// each object the same fields, and each leaf the same scalar, byte for byte.
    /// It decodes no scalar, and stops at the first difference.
    pub(crate) fn is_held_by(&self, node: ArchivedNode<'_>) -> AdbResult<bool> {
        let unread = Unread::new(node.blob_len());

        self.is_held_from(self.vnode(self.root), node, &unread, &mut Vec::new())
    }

    /// Whether `node` holds `vnode`, with all that it holds, on a walk that may still read `unread`.
    /// Each scalar of the tree is encoded into `scratch`, a buffer reused from leaf to leaf.
    fn is_held_from<'a>(
        &self,
        vnode: &Vnode,
        node: ArchivedNode<'a>,
        unread: &Unread<'a>,
        scratch: &mut Vec<u8>,
    ) -> AdbResult<bool> {
        match (vnode, node.kind()?) {
            (Vnode::Leaf(scalar), _) => node.holds_scalar(scalar, unread, scratch),
            (Vnode::List(elements), NodeKind::List) => {
                let mut all = node.elements();
                all.open(unread)?;
                if all.len() != elements.len() {
                    return Ok(false);
                }

                // Asked for one by one, rather than zipped: a pair would move each stored one through memory.
                let mut elements = elements.iter();
                for stored in &mut all {
                    let stored = stored?;
                    let held = elements
                        .next()
                        .map(|element| self.is_child_held_by(element, stored, unread, scratch));

                    if held.transpose()? != Some(true) {
                        return Ok(false);
                    }
                }

                Ok(true)
            }
            (Vnode::Object(fields), NodeKind::Object) => {
                let mut all = node.fields(unread);
                all.open()?;
                if all.len() != fields.len() {
                    return Ok(false);
                }

                // Both are sorted by name.
                let mut fields = fields.iter();
                for stored in &mut all {
                    let (stored_name, stored) = stored?;
                    let held = fields
                        .next()
                        .filter(|(name, _)| stored_name == name.as_str())
                        .map(|(_, field)| self.is_child_held_by(field, stored, unread, scratch));

                    if held.transpose()? != Some(true) {
                        return Ok(false);
                    }
                }

                Ok(true)
            }
            _ => Ok(false),
        }
    }

    /// Whether `node` holds the vnode that a container holds as `child`:
    /// a scalar is compared at once, for which [`is_held_from`](Self::is_held_from) would be one more call.
    #[inline]
    fn is_child_held_by<'a>(
        &self,
        child: &Child,
        node: ArchivedNode<'a>,
        unread: &Unread<'a>,
        scratch: &mut Vec<u8>,
    ) -> AdbResult<bool> {
        match child {
            Child::Leaf(scalar) => node.holds_scalar(scalar, unread, scratch),
            Child::Container(number) => self.is_held_from(self.vnode(*number), node, unread, scratch),
        }
    }

    /// The value that the tree holds.
    pub(crate) fn into_value(mut self) -> Value {
        let root = self.taken(self.root);

        self.value_of(root)
    }

    /// The value of `vnode`, taken out of the tree with each container that it holds.
    fn value_of(&mut self, vnode: Vnode) -> Value {
        match vnode {
            Vnode::Leaf(scalar) => Value::Leaf(scalar),
            Vnode::List(elements) => {
                let elements = elements.into_iter().map(|element| self.value_of_child(element));

                Value::List(elements.collect())
            }
            Vnode::Object(fields) => {
                let fields = fields
                    .into_iter()
                    .map(|(name, field)| (String::from(name), self.value_of_child(field)));

                Value::Node(fields.collect())
            }
        }
    }

    /// The value of the vnode that a container held as `child`, taken out of the tree as well.
    fn value_of_child(&mut self, child: Child) -> Value {
        match child {
            Child::Leaf(scalar) => Value::Leaf(scalar),
            Child::Container(number) => {
                let container = self.taken(number);

                self.value_of(container)
            }
        }
    }

    /// A copy of the value that the tree holds.
    pub(crate) fn to_value(&self) -> Value {
        self.copy_of(self.vnode(self.root).view())
    }

    /// A copy of the value of `vnode`, with all that it holds.
    fn copy_of(&self, vnode: View<'_>) -> Value {
        match vnode {
            View::Leaf(scalar) => Value::Leaf(scalar.clone()),
            View::List(elements) => {
                let elements = elements.iter().map(|element| self.copy_of(self.view(element)));

                Value::List(elements.collect())
            }
            View::Object(fields) => {
                let fields = fields
                    .iter()
                    .map(|(name, field)| (name.to_string(), self.copy_of(self.view(field))));

                Value::Node(fields.collect())
            }
        }
    }

    /// Fails with [`TooDeep`](AdbError::TooDeep) where `at` leads to a vnode that stands deeper than one may,
    /// or through one, as a read of a stored value does: a tree made from a value in memory may hold some.
    #[inline]
    pub(crate) fn check_reach(&self, at: &VPath) -> AdbResult<()> {
        // No vnode on the way stands deeper than the path is long.
        if self.depth.below(at.len()).is_allowed() {
            return Ok(());
        }

        self.check_last(at)
    }

    /// Fails with [`TooDeep`](AdbError::TooDeep) where the last vnode on the way to the one at `at`,
    /// that one included, stands deeper than one may.
    #[cold]
    fn check_last(&self, at: &VPath) -> AdbResult<()> {
        let (steps, _) = self.last_on_the_way(at, self.above(at));

        self.depth.below(steps).check()
    }

    /// The vnode at `at`, if any.
    #[inline]
    fn find(&self, at: &VPath) -> AdbResult<Option<View<'_>>> {
        self.check_reach(at)?;

        Ok(self.held(at, self.above(at)))
    }

    /// What `read` takes of the vnode at `at`, which must be of the kind `needed`:
    /// `read` answers `None` for a vnode of any other, and the read then fails, as it does where nothing stands,
    /// by the error of the same read of a stored value ([`InPlace`](super::InPlace)).
    fn read_at<T>(&self, at: &VPath, needed: NodeKind, read: impl FnOnce(View<'_>) -> Option<T>) -> AdbResult<T> {
        self.check_reach(at)?;

        let above = self.above(at);

        self.held(at, above)
            .and_then(read)
            .ok_or_else(|| self.refused(at, above, needed))
    }

    /// The error of a read that needs, at `at`, a vnode of the kind `needed`, and finds none,
    /// where [`above`](Self::above) led to `above`.
    #[cold]
    fn refused(&self, at: &VPath, above: Arrival, needed: NodeKind) -> AdbError {
        let (steps, last) = self.last_on_the_way(at, above);

        stopped(at, steps, last.kind(), needed.as_str())
    }

    /// The last vnode on the way to the one at `at`, that one included, where [`above`](Self::above) led to `above`:
    /// how many steps lead to it, then the vnode.
    fn last_on_the_way(&self, at: &VPath, above: Arrival) -> (usize, View<'_>) {
        let container = self.vnode(above.vnode);

        // It is what that container holds next, if anything: the vnode at `at`, or a leaf.
        match at.segment(above.steps).and_then(|segment| container.child(segment)) {
            Some(child) => (above.steps + 1, self.view(child)),
            None => (above.steps, container.view()),
        }
    }
}

impl Vnodes for &Tree {
    type Error = Infallible;

    fn id(self) -> Option<TreeId> {
        Some(self.ids.of(self.shifts))
    }

    #[inline]
    fn root(self) -> u32 {
        self.root
    }

    /// Down the containers alone: a scalar, which has no number, ends the way as nothing would.
    #[inline]
    fn down(self, mut vnode: u32, segments: &[Segment]) -> Result<Arrival, Infallible> {
        let mut steps = 0;

        for segment in segments {
            let Some(Child::Container(child)) = self.vnode(vnode).child(segment) else {
                break;
            };

            vnode = *child;
            steps += 1;
        }

        Ok(Arrival {
            vnode,
            steps,
        })
    }

    #[inline]
    fn stands(self, vnode: u32) -> bool {
        self.vnodes.get(vnode as usize).is_some_and(Option::is_some)
    }
}

impl Reader for Tree {
    fn scalar_at(&self, at: &VPath) -> AdbResult<Option<Scalar>> {
        Ok(match self.find(at)? {
            Some(View::Leaf(scalar)) => Some(scalar.clone()),
            _ => None,
        })
    }

    fn kind_at(&self, at: &VPath) -> AdbResult<Option<NodeKind>> {
        Ok(self.find(at)?.map(View::kind))
    }

    fn len_at(&self, at: &VPath) -> AdbResult<usize> {
        self.read_at(at, NodeKind::List, |vnode| match vnode {
            View::List(elements) => Some(elements.len()),
            _ => None,
        })
    }

    fn keys_at(&self, at: &VPath) -> AdbResult<Vec<String>> {
        self.read_at(at, NodeKind::Object, |vnode| match vnode {
            View::Object(fields) => Some(fields.keys().map(SmolStr::to_string).collect()),
            _ => None,
        })
    }

    fn exists_at(&self, at: &VPath) -> AdbResult<bool> {
        Ok(self.find(at)?.is_some())
    }

    fn leaf_at(&self, at: &VPath) -> AdbResult<Scalar> {
        self.read_at(at, NodeKind::Leaf, |vnode| match vnode {
            View::Leaf(scalar) => Some(scalar.clone()),
            _ => None,
        })
    }

    fn max_depth(&self) -> u32 {
        self.depth.left()
    }
}

#[cfg(test)]
mod tests {
    use std::{assert_matches, iter};

    use super::*;
    use crate::{
        access::edits::{assert_leads, each_edit, reads, reads_of, told, Edit, Edits},
        codec::{encode, flipped, ArchivedValue},
    };

    /// The tree of the value that `blob` stores, which stands at `depth`.
    fn read(blob: &[u8], depth: Depth) -> AdbResult<Tree> {
        Tree::read(ArchivedValue::new(blob, depth)?.root())
    }

    /// The tree of `value`, to graft into another one.
    fn built(value: &Value) -> Tree {
        Tree::of(value.clone(), Depth::default())
    }

    /// Makes `edit` on `tree`, and returns whether it removed a vnode.
    fn make(edit: &Edit, tree: &mut Tree) -> AdbResult<bool> {
        let (at, vnode) = match edit {
            Edit::Scalar(at, scalar) => (at, Vnode::Leaf(scalar.clone())),
            Edit::Container(at, list) => (at, Vnode::container(*list)),
            Edit::Vnode(at, vnode) => return tree.graft(at, built(vnode)).map(|()| false),
            Edit::Removal(at) => return Ok(tree.remove(at)),
            // Where no list stands, it changes nothing: the refusal is that of the read.
            Edit::Room(at, index) => {
                tree.make_room(&at.child_index(*index as u64));

                return tree.len_at(at).map(|_| false);
            }
        };

        let reached = tree.reach(at);
        let kept = matches!(edit, Edit::Container(..)) && reached.found() == Some(vnode.kind());
        if !kept {
            tree.put(at, reached, vnode)?;
        }

        Ok(false)
    }

    #[test]
    fn the_root_tells_what_it_holds_and_the_paths_that_lead_through_it() {
        let leaf = || Value::Leaf(Scalar::Null);
        let list = || Value::List(vec![leaf(), leaf()]);
        let object = Value::Node(BTreeMap::from([
            (String::from("list"), list()),
            (String::from("leaf"), leaf()),
        ]));

        for (value, names) in [(&leaf(), &[][..]), (&list(), &["", ""]), (&object, &["leaf", "list"])] {
            let tree = built(value);

            assert_eq!(tree.len(), names.len(), "{value:?}");
            assert_eq!(tree.children().map(|(name, _)| name).collect::<Vec<_>>(), names);
            assert_eq!(tree.holds("list"), names.contains(&"list"), "{value:?}");
        }

        let tree = built(&object);
        for (at, leads_below) in [
            ("", false),
            ("leaf", false),
            ("leaf[0]", false),
            ("list", false),
            ("list[0]", true),
            ("list[2]", true),
            ("none[0]", false),
        ] {
            assert_eq!(tree.leads_below(&VPath::parse(at).unwrap()), leads_below, "{at}");
        }
    }

    #[test]
    fn a_path_leads_to_the_same_vnode_as_in_a_value_after_each_edit_of_the_tree_it_was_followed_down() {
        for steps in [0, 15, 30] {
            let (value, paths, edits) = each_edit(steps);
            let blob = encode(&value, Layout::NEWEST, Depth::default()).unwrap();

            for edit in &edits {
                // The tree of the bytes that store the value, and that of the value itself.
                for mut tree in [read(&blob, Depth::default()).unwrap(), built(&value)] {
                    let mut value = value.clone();
                    assert_leads(&tree, &paths, &value, None);

                    assert_eq!(told(make(edit, &mut tree)), told(edit.on(&mut value)), "{edit:?}");
                    assert_leads(&tree, &paths, &value, Some(edit));
                }
            }
        }
    }

    #[test]
    fn a_tree_answers_each_edit_and_each_read_as_a_value_does() {
        // Below a path that holds its segments itself, one that comes to share some, and one that shares most of them.
        for steps in [0, 15, 30] {
            let mut edits = Edits::new(steps);
            let mut value = Value::new_empty_node();
            let mut tree = Tree::new(Depth::default());

            for _ in 0..3_000 {
                let edit = edits.draw(&value);
                let given = tree.vnodes.len();
                let made = make(&edit, &mut tree);

                // A refused vnode leaves none of its containers in the tree, where nothing would name them.
                if made.is_err() {
                    assert_eq!(tree.vnodes.len(), given, "{edit:?}");
                }

                assert_eq!(told(made), told(edit.on(&mut value)), "{edit:?}");
                assert_eq!(
                    tree.blob(Layout::NEWEST).unwrap(),
                    encode(&value, Layout::NEWEST, Depth::default()).unwrap(),
                    "{edit:?}"
                );

                for _ in 0..4 {
                    let at = edits.path();
                    assert_eq!(reads(&tree, &at), reads_of(&value, &at), "at '{at}', after {edit:?}");
                }
            }

            assert_eq!(tree.into_value(), value);
        }
    }

    #[test]
    fn a_tree_read_from_the_bytes_of_a_value_holds_that_value_or_fails_as_its_decoding_does() {
        let mut edits = Edits::new(2);
        let mut value = Value::new_empty_node();
        while value
            .subtree(&VPath::root())
            .is_some_and(|value| encode(value, Layout::NEWEST, Depth::default()).unwrap().len() < 200)
        {
            let _ = edits.draw(&value).on(&mut value);
        }

        let sound = encode(&value, Layout::NEWEST, Depth::default()).unwrap();
        let tree = read(&sound, Depth::default()).unwrap();
        assert_eq!(tree.blob(Layout::NEWEST).unwrap(), sound);

        // Whichever bit of the bytes flips, and wherever the database stops.
        let depths = [Depth::default(), Depth::root(3)];
        for (blob, depth) in flipped(&sound)
            .chain([sound.to_vec()])
            .flat_map(|blob| depths.map(|depth| (blob.clone(), depth)))
        {
            let decoded = ArchivedValue::new(&blob, depth).and_then(|view| view.root().to_value());
            let held = ArchivedValue::new(&blob, depth).and_then(|view| tree.is_held_by(view.root()));

            match &decoded {
                Ok(decoded) => assert_eq!(held.unwrap(), *decoded == value),
                Err(_) => assert!(!held.unwrap_or(false)),
            }

            assert_eq!(told(read(&blob, depth).map(Tree::into_value)), told(decoded));
        }
    }

    #[test]
    fn a_vnode_holds_a_tree_only_when_each_vnode_and_each_scalar_matches_it() {
        let node = |fields: &[(&str, Value)]| {
            let fields = fields.iter().map(|(name, field)| ((*name).to_string(), field.clone()));

            Value::Node(fields.collect())
        };

        let value = node(&[
            (
                "list",
                Value::new_list(vec![
                    Value::Leaf(Scalar::I64(1)),
                    Value::new_list(vec![Value::Leaf(Scalar::I64(2))]),
                ]),
            ),
            (
                "object",
                node(&[
                    ("a", Value::Leaf(Scalar::Str(String::from("x")))),
                    ("b", Value::new_empty_node()),
                ]),
            ),
            ("zero", Value::Leaf(Scalar::F64(-0.0))),
            ("nan", Value::Leaf(Scalar::F64(f64::NAN))),
        ]);

        let blob = encode(&value, Layout::NEWEST, Depth::default()).unwrap();
        let root = ArchivedValue::new(&blob, Depth::default()).unwrap().root();

        // The value it was encoded from, a NaN included, though a NaN is not equal to itself, and its parts as well.
        let list = root.navigate(&VPath::root().child_name("list")).unwrap().unwrap();

        assert!(built(&value).is_held_by(root).unwrap());
        assert!(built(&value.get_value("list").unwrap()).is_held_by(list).unwrap());

        // Any difference, however deep: a scalar of another value or another type, `0.0` for `-0.0`,
        // an element or a field more or less, one in another place or under another name, a vnode of another kind.
        let with = |path: &str, replacement: Value| {
            let mut variant = value.clone();
            assert!(variant.set_value(path, replacement), "{path}");

            variant
        };

        let without = |path: &str| {
            let mut variant = value.clone();
            assert!(variant.remove_value(path), "{path}");

            variant
        };

        let variants = [
            with("list[1][0]", Value::Leaf(Scalar::I64(3))),
            with("list[0]", Value::Leaf(Scalar::U8(1))),
            with("zero", Value::Leaf(Scalar::F64(0.0))),
            with("object/a", Value::Leaf(Scalar::Str(String::from("xy")))),
            with("list[2]", Value::Leaf(Scalar::Null)),
            without("list[0]"),
            with("object/c", Value::Leaf(Scalar::Null)),
            without("object/b"),
            with(
                "list",
                Value::new_list(vec![
                    Value::new_list(vec![Value::Leaf(Scalar::I64(2))]),
                    Value::Leaf(Scalar::I64(1)),
                ]),
            ),
            with(
                "object",
                node(&[
                    ("a", Value::Leaf(Scalar::Str(String::from("x")))),
                    ("c", Value::new_empty_node()),
                ]),
            ),
            with("object/b", Value::new_empty_list()),
            with("zero", Value::new_empty_list()),
            with("list", Value::new_empty_node()),
            Value::Leaf(Scalar::Null),
        ];

        for variant in variants {
            assert!(!built(&variant).is_held_by(root).unwrap(), "{variant:?}");
        }
    }

    #[test]
    fn a_stored_vnode_is_read_and_compared_once_wherever_offsets_lead_to_it() {
        // Two lists of the same elements, each of which stands in the blob on its own, or once for them all.
        for (times, sound) in [(1, true), (10, false)] {
            let elements = Value::List(vec![Value::Leaf(Scalar::Str("x".repeat(100))); times]);
            let blob = NodeEncoder::blob(Layout::NEWEST, Depth::default(), |enc| {
                enc.begin()?;
                let text = enc.leaf(&Scalar::Str("x".repeat(100)))?;

                Ok(enc.list(&vec![text; times]))
            })
            .unwrap();

            let root = ArchivedValue::new(&blob, Depth::default()).unwrap().root();
            for answer in [built(&elements).is_held_by(root), Tree::read(root).map(|_| true)] {
                assert_eq!(answer.is_ok_and(|held| held), sound);
            }
        }
    }

    #[test]
    fn a_write_deeper_than_the_database_takes_a_value_is_refused_and_changes_nothing() {
        let below = |steps: usize| iter::repeat_n("k", steps).fold(VPath::root(), |at, name| at.child_name(name));

        for max in [0, 1, 20] {
            let mut tree = Tree::new(Depth::root(max));
            let (deepest, deeper) = (below(max as usize), below(max as usize + 1));
            assert_eq!(tree.max_depth(), max);

            tree.put(&deepest, tree.reach(&deepest), Vnode::container(false))
                .unwrap();
            let before = tree.blob(Layout::NEWEST).unwrap();

            for refused in [
                tree.put(&deeper, tree.reach(&deeper), Vnode::Leaf(Scalar::Null)),
                tree.graft(&deeper, built(&Value::default())),
            ] {
                assert_matches!(refused, Err(AdbError::TooDeep { max_depth }) if max_depth == max);
            }

            assert_eq!(tree.blob(Layout::NEWEST).unwrap(), before);
        }
    }
}
