//! ArborDb's own zero-copy value format — its answer to rkyv, specialised for a
//! [`Value`] and free of any alignment requirement.
//!
//! [`encode`](super::encode) serialises a `Value` into one self-contained blob laid out with
//! **offset tables**, so any field or element is reached by following an offset
//! rather than by decoding what comes before it:
//!
//! - a **leaf** is the scalar's own byte codec ([`Scalar::encode`]), behind what tells it from a container;
//! - a **list** is a count followed by where each element stands (an O(1) jump to element `i`);
//! - an **object** tells where the name and the vnode of each of its fields stand, in the order of the names, where a
//!   field is found without a look at most of them.
//!
//! The tree is laid out children-first with the root last; a 5-byte header (`version` + root offset)
//! opens the blob. Its [layout](super::layout) has two versions. In the first one, that of ArborDb 1.0,
//! each object holds its own names, and each position is an offset from the start of the blob, in four bytes.
//! In the second one, the objects of a value share their names, and the lists that these make;
//! a child is told by how far before its container it stands; and each of these numbers takes as few bytes as it needs.
//!
//! An [`ArchivedValue`] borrows the blob bytes wherever they lie —
//! on the read path, the engine's page itself, or the table's cached copy of a small
//! entry — and navigates them in place: every multi-byte read is an explicit
//! `from_be_bytes` over an unaligned slice, so nothing needs copying into an aligned
//! buffer first (rkyv's cost that this format avoids).
//!
//! Nothing says that a blob holds what `encode` wrote: each read checks what it is about to follow
//! (see [`bounds`](super::bounds)), so that a corrupted blob fails it with [`AdbError::Corrupt`].

use super::{
    bounds::{leads_back, read_twice, room},
    fields::{find_field, FieldList},
    layout::{
        Element,
        Field,
        Widths,
        LEAF,
        LIST,
        NODE,
        SHORT_LEAF,
        SHORT_LIST,
        SHORT_LIST_LAST,
        SHORT_OBJECT,
        SHORT_OBJECT_LAST,
    },
    leaf::ArchivedLeaf,
    numbers::{number_at, split_number},
    read::{find, read_name, read_table, read_u8, read_u32, text, truncated},
    Depth,
    Layout,
};

use crate::{
    data::Scalar,
    error::{AdbError, AdbResult},
    vnode::NodeKind,
    path::{position, Arrival, Segment, TreeId, TreeState, VPath, Vnodes},
    value::Value,
};

/// Decodes a whole blob back into an owned [`Value`], whose root stands at `depth`.
pub(crate) fn decode(blob: &[u8], depth: Depth) -> AdbResult<Value> {
    ArchivedValue::new(blob, depth)?.root().to_value()
}

/// A validated, zero-copy view over a value blob.
///
/// Holds a borrow of the blob (on a read, the engine's page or a cached copy of a
/// small entry) and the offset of its root vnode. Navigation reads happen straight
/// out of the borrowed bytes.
pub(crate) struct ArchivedValue<'a> {
    /// The borrowed value blob.
    blob:  &'a [u8],
    /// Offset of the root vnode within `blob`.
    root:  u32,
    /// Where the root vnode stands, and how many steps below it one may stand.
    depth: Depth,
}

impl<'a> ArchivedValue<'a> {
    /// Validates the header of `blob` and captures its root offset: the root stands at `depth`.
    pub(crate) fn new(blob: &'a [u8], depth: Depth) -> AdbResult<Self> {
        let version = *blob
            .first()
            .ok_or_else(|| AdbError::Corrupt("empty value blob".into()))?;

        if !Layout::is_known(version) {
            return Err(AdbError::SchemaMismatch(format!(
                "value blob format version {version}, which this release does not read"
            )));
        }

        let root = read_u32(blob, 1)?;

        Ok(Self {
            blob,
            root,
            depth,
        })
    }

    /// Re-wraps `blob` at an already-validated `root` offset, skipping the header
    /// re-check — for a cursor (an [`ArchivedReader`](crate::access::ArchivedReader))
    /// that validated the header once at construction and re-views the same blob on
    /// every field read.
    pub(crate) fn with_root(blob: &'a [u8], root: u32, depth: Depth) -> Self {
        Self {
            blob,
            root,
            depth,
        }
    }

    /// The captured root-vnode offset, so a caller can memoise a validated view and
    /// rebuild it with [`with_root`](Self::with_root) without re-reading the header.
    pub(crate) fn root_offset(&self) -> u32 {
        self.root
    }

    /// The root vnode.
    pub(crate) fn root(&self) -> ArchivedNode<'a> {
        ArchivedNode {
            blob:  self.blob,
            off:   self.root,
            depth: self.depth,
        }
    }

    /// If `at` lands on a leaf, the bytes that it stands in, which a same-width overwrite may patch in place.
    /// `None` if the path is absent or does not land on a leaf.
    /// `tree` tells the value from any other, as for [`ArchivedNode::navigate_in`].
    pub(crate) fn leaf_span(&self, at: &VPath, tree: Option<TreeState<'_>>) -> AdbResult<Option<LeafSpan>> {
        match self.root().navigate_in(at, tree)? {
            Some(node) => node.leaf_span(),
            None => Ok(None),
        }
    }
}

/// The bytes of its blob that a leaf stands in.
pub(crate) struct LeafSpan {
    /// The offset of the first one.
    pub(crate) start:  usize,
    /// How many there are.
    pub(crate) len:    usize,
    /// The version of the layout that the leaf is written in, for the one that takes its place.
    pub(crate) layout: Layout,
}

/// The part of a stored value below one of its vnodes, as a path goes down it ([`VPath::follow`]):
/// the offset of a vnode tells where it stands.
#[derive(Clone, Copy)]
struct Stored<'a> {
    /// The vnode that the path starts from: a copy of it, here, would have each read write it to the stack twice.
    root: &'a ArchivedNode<'a>,
    /// What tells the value from any other one, unless a single path is followed down it.
    tree: Option<TreeState<'a>>,
}

impl Vnodes for Stored<'_> {
    type Error = AdbError;

    #[inline]
    fn id(self) -> Option<TreeId> {
        self.tree.map(TreeState::id)
    }

    #[inline]
    fn root(self) -> u32 {
        self.root.off
    }

    /// The loop of every read of a stored value: one for each version of the layout, which the first vnode tells,
    /// since a blob has a single one. In a loop for both, the two would compete for the registers.
    #[inline(always)]
    fn down(self, vnode: u32, segments: &[Segment]) -> AdbResult<Arrival> {
        let node = ArchivedNode {
            off: vnode,
            ..*self.root
        };

        if segments.is_empty() {
            return Ok(Arrival {
                vnode,
                steps: 0,
            });
        }

        match node.layout()? {
            Layout::V1 => node.down_tables(segments),
            Layout::V2 => node.down_distances(segments),
        }
    }
}

/// A cursor at one vnode inside a value blob, navigated zero-copy.
#[derive(Clone, Copy)]
pub(crate) struct ArchivedNode<'a> {
    /// The borrowed value blob this cursor reads from.
    blob:  &'a [u8],
    /// Offset of this vnode within `blob`.
    off:   u32,
    /// How many steps below the root of the value this vnode stands, and how many one may.
    depth: Depth,
}

impl<'a> ArchivedNode<'a> {
    /// The length of the whole blob this vnode belongs to.
    pub(crate) fn blob_len(&self) -> usize {
        self.blob.len()
    }

    /// Where this vnode stands in its value.
    pub(crate) fn depth(&self) -> Depth {
        self.depth
    }

    /// The borrowed blob.
    #[inline]
    pub(super) fn blob(&self) -> &'a [u8] {
        self.blob
    }

    /// The offset of this vnode in the blob.
    #[inline]
    pub(super) fn offset(&self) -> u32 {
        self.off
    }

    /// The bytes from the first one of this vnode on.
    #[inline]
    pub(super) fn bytes(&self) -> &'a [u8] {
        self.blob.get(self.off as usize..).unwrap_or_default()
    }

    /// The bytes from the one that follows the discriminant of this vnode on.
    #[inline]
    pub(super) fn body(&self) -> &'a [u8] {
        self.blob.get(self.off as usize + 1..).unwrap_or_default()
    }

    /// The discriminant of this vnode, its first byte.
    #[inline]
    pub(super) fn tag(&self) -> AdbResult<u8> {
        read_u8(self.blob, self.off as usize)
    }

    /// The kind of this vnode.
    #[inline]
    pub(crate) fn kind(&self) -> AdbResult<NodeKind> {
        match self.tag()? {
            SHORT_LEAF.. | LEAF => Ok(NodeKind::Leaf),
            SHORT_LIST..=SHORT_LIST_LAST | LIST => Ok(NodeKind::List),
            SHORT_OBJECT..=SHORT_OBJECT_LAST | NODE => Ok(NodeKind::Object),
            other => Err(unknown(other)),
        }
    }

    /// The version of the layout that this vnode is written in.
    #[inline]
    pub(super) fn layout(&self) -> AdbResult<Layout> {
        Ok(if self.tag()? < SHORT_LIST {
            Layout::V1
        } else {
            Layout::V2
        })
    }

    /// The table of this vnode, a container of version 1: an entry for each of its children.
    #[inline]
    pub(super) fn table<const N: usize>(&self) -> AdbResult<&'a [[u8; N]]> {
        read_table(self.blob, self.off as usize + 1)
    }

    /// Follows `segments` from this vnode, of version 1, as far as they lead.
    ///
    /// Each step goes on, or leaves the loop, from where it finds out:
    /// were it a function that returns an `Option`, in a `Result`, each read would take a tenth more time.
    #[inline(always)]
    fn down_tables(mut self, segments: &[Segment]) -> AdbResult<Arrival> {
        let mut steps = 0;
        for segment in segments {
            // An index leads to an element of a list, and a name to a field of an object.
            self.off = match (self.tag()?, segment) {
                (LIST, Segment::Index(index)) => {
                    let table: &[Element] = self.table()?;
                    let Some(entry) = table.get(position(*index)) else {
                        break;
                    };

                    self.step(entry)?
                }
                (NODE, Segment::Name(name)) => {
                    let table: &[Field] = self.table()?;
                    let Some(entry) = find(self.blob, table, name.as_str())? else {
                        break;
                    };

                    self.step(entry)?
                }
                _ => break,
            };

            steps += 1;
        }

        Ok(Arrival {
            vnode: self.off,
            steps,
        })
    }

    /// [`down_tables`](Self::down_tables), from a vnode of version 2.
    #[inline(always)]
    fn down_distances(mut self, segments: &[Segment]) -> AdbResult<Arrival> {
        let mut steps = 0;
        for segment in segments {
            let tag = self.tag()?;
            let widths = Widths::told_by(tag);

            self.off = match (tag & !Widths::BITS, segment) {
                (SHORT_OBJECT, Segment::Name(name)) => {
                    let (fields, distances) = split_number(self.body(), widths.head).ok_or_else(truncated)?;
                    let Some(index) = find_field(self.blob, fields, name.as_str())? else {
                        break;
                    };

                    self.step_back(number_at(distances, widths.each, index).ok_or_else(truncated)?)?
                }
                (SHORT_LIST, Segment::Index(index)) => {
                    let (count, distances) = split_number(self.body(), widths.head).ok_or_else(truncated)?;
                    let index = position(*index);
                    if index >= count as usize {
                        break;
                    }

                    self.step_back(number_at(distances, widths.each, index).ok_or_else(truncated)?)?
                }
                _ => break,
            };

            steps += 1;
        }

        Ok(Arrival {
            vnode: self.off,
            steps,
        })
    }

    /// The offset of the child of this vnode that `entry`, an entry of its table, ends with:
    /// each step down a value of version 1 is taken here.
    ///
    /// The encoder writes a container after its children: an offset that leads anywhere else is corrupted,
    /// and one that led back to a vnode above this one would make a value without end.
    #[inline]
    fn step<const N: usize>(&self, entry: &[u8; N]) -> AdbResult<u32> {
        let off = read_u32(entry, N - size_of::<u32>())?;
        if off >= self.off {
            return Err(leads_back());
        }

        Ok(off)
    }

    /// The offset of the child that stands `distance` bytes before this vnode:
    /// each step down a value of version 2 is taken here, and leads to no other place either
    /// (see [`step`](Self::step)).
    #[inline]
    fn step_back(&self, distance: u32) -> AdbResult<u32> {
        match self.off.checked_sub(distance) {
            Some(off) if distance > 0 => Ok(off),
            _ => Err(leads_back()),
        }
    }

    /// The child of this vnode that stands at `off`, for a walk that goes on from there.
    ///
    /// One that stands deeper than the database takes a value is refused, since the walk could overflow the stack
    /// there: the value may be sound, stored where the limit was higher.
    /// One that does not stand before this vnode is refused too (see [`step`](Self::step)).
    #[inline(always)]
    pub(super) fn child(&self, off: u32) -> AdbResult<ArchivedNode<'a>> {
        if off >= self.off {
            return Err(leads_back());
        }

        Ok(ArchivedNode {
            blob: self.blob,
            off,
            depth: self.depth.down()?,
        })
    }

    /// This vnode as a leaf, whose scalar is left to decode, or `None` for a container — reading the
    /// discriminant byte **once**, unlike a `kind()` then `scalar()` pair.
    #[inline]
    pub(crate) fn leaf(&self) -> AdbResult<Option<ArchivedLeaf<'a>>> {
        let (first, body) = self.bytes().split_first().ok_or_else(truncated)?;

        ArchivedLeaf::read(*first, body)
    }

    /// Whether this vnode is a `Null` leaf, which it tells without decoding the scalar of any other.
    #[cfg(feature = "serde")]
    pub(crate) fn is_null(&self) -> AdbResult<bool> {
        Ok(self.leaf()?.is_some_and(|leaf| leaf.is_null()))
    }

    /// This leaf's scalar (materialising strings/bytes) if it is a leaf, or `None` otherwise.
    /// The hot scalar read (`get`) goes through this.
    pub(crate) fn scalar_if_leaf(&self) -> AdbResult<Option<Scalar>> {
        match self.leaf()? {
            Some(mut leaf) => leaf.scalar().map(Some),
            None => Ok(None),
        }
    }

    /// The bytes that this vnode stands in, if it is a leaf, or `None` otherwise.
    ///
    /// Their length is measured by decoding the scalar, so it holds for both the
    /// fixed-width scalars and the length-prefixed ones (strings, bytes, bignums).
    fn leaf_span(&self) -> AdbResult<Option<LeafSpan>> {
        let Some(mut leaf) = self.leaf()? else {
            return Ok(None);
        };

        leaf.scalar()?;

        Ok(Some(LeafSpan {
            start:  self.off as usize,
            len:    1 + leaf.taken(),
            layout: self.layout()?,
        }))
    }

    /// The number of elements if this is a list vnode, or `None` otherwise —
    /// reading the discriminant byte **once**, which a `kind()` first would read twice.
    #[inline(always)]
    pub(crate) fn len_if_list(self) -> AdbResult<Option<usize>> {
        let widths = match self.tag()? {
            tag @ SHORT_LIST..=SHORT_LIST_LAST => Widths::told_by(tag),
            LIST => Widths {
                head: size_of::<u32>(),
                each: size_of::<Element>(),
            },
            _ => return Ok(None),
        };

        let (count, table) = split_number(self.body(), widths.head).ok_or_else(truncated)?;
        room(count, widths.each, table)?;

        Ok(Some(count as usize))
    }

    /// Follows a [`VPath`] from this vnode, returning the vnode it lands on, or
    /// `None` if a segment leads nowhere: for a single read of the value, after which no path need remember it.
    #[inline]
    pub(crate) fn navigate(self, at: &VPath) -> AdbResult<Option<ArchivedNode<'a>>> {
        self.navigate_in(at, None)
    }

    /// [`navigate`](Self::navigate), for one of the many reads of a value that a `load` or a `store` makes:
    /// `tree` tells the value from any other, for the paths to remember where its vnodes stand ([`VPath::follow`]).
    #[inline(always)]
    pub(crate) fn navigate_in(self, at: &VPath, tree: Option<TreeState<'_>>) -> AdbResult<Option<ArchivedNode<'a>>> {
        let (node, steps) = self.follow(at, tree)?;
        if !node.is_within_reach() {
            return Err(node.out_of_reach());
        }

        Ok((steps == at.len()).then_some(node))
    }

    /// Follows a [`VPath`] from this vnode as far as it leads, returning the last vnode on the way,
    /// and how many of its segments lead there: all of them, unless one leads nowhere.
    ///
    /// It takes no more stack at each step down, so that the vnode may stand deeper than the database takes a value:
    /// the caller refuses it there ([`is_within_reach`](Self::is_within_reach)), once for the whole path.
    /// To return that refusal from here would have each read that passes copy the vnode part by part.
    #[inline]
    pub(crate) fn follow(self, at: &VPath, tree: Option<TreeState<'_>>) -> AdbResult<(ArchivedNode<'a>, usize)> {
        let arrival = self.walk_along(at, tree)?;
        let last = ArchivedNode {
            blob:  self.blob,
            off:   arrival.vnode,
            depth: self.depth.below(arrival.steps),
        };

        Ok((last, arrival.steps))
    }

    /// Whether the database takes a value as deep as this vnode stands.
    #[inline]
    pub(crate) fn is_within_reach(&self) -> bool {
        self.depth.is_allowed()
    }

    /// The refusal of this vnode, which stands deeper than the database takes a value.
    /// It takes the vnode itself: a reference to it would have each read that passes write the vnode to the stack.
    #[cold]
    pub(crate) fn out_of_reach(self) -> AdbError {
        self.depth.too_deep()
    }

    /// The offset of the vnode that [`follow`](Self::follow) returns, and how many segments of `at` lead there:
    /// what the walk alone changes. The whole vnode, handed back through memory, would slow each read by a tenth.
    /// It is no generic function, so that it is compiled in this crate, with all that it calls at each step,
    /// rather than in that of the user, for each type that they load.
    fn walk_along(self, at: &VPath, tree: Option<TreeState<'_>>) -> AdbResult<Arrival> {
        at.follow(Stored {
            root: &self,
            tree,
        })
    }

    /// The field names of this vnode, in name order, if it is an object, or `None` otherwise —
    /// reading the discriminant byte **once**, which a `kind()` first would read twice.
    pub(crate) fn keys_if_object(&self) -> AdbResult<Option<Vec<String>>> {
        match self.tag()? {
            NODE => {
                let table: &[Field] = self.table()?;
                let mut names = Vec::with_capacity(table.len());
                let mut left = self.blob.len();
                for entry in table {
                    let name = read_name(self.blob, entry)?;
                    left = left.checked_sub(name.len()).ok_or_else(read_twice)?;
                    names.push(text(name)?.to_string());
                }

                Ok(Some(names))
            }
            tag @ SHORT_OBJECT..=SHORT_OBJECT_LAST => {
                let (fields, _) = split_number(self.body(), Widths::told_by(tag).head).ok_or_else(truncated)?;

                FieldList::read(self.blob, fields)?.names(self.blob).map(Some)
            }
            _ => Ok(None),
        }
    }
}

/// The refusal of a vnode whose first byte, `tag`, begins none.
#[cold]
#[inline(never)]
fn unknown(tag: u8) -> AdbError {
    AdbError::Corrupt(format!("unknown value vnode tag {tag}"))
}

#[cfg(test)]
mod tests {
    use std::assert_matches;

    use super::*;
    use crate::{
        codec::{encode, flipped, layout::HEADER_LEN, NodeEncoder},
        path::TreeIds,
    };

    fn roundtrip(value: Value) {
        for layout in Layout::ALL {
            let blob = encode(&value, layout, Depth::default()).unwrap();

            assert_eq!(decode(&blob, Depth::default()).unwrap(), value, "{layout:?}");
        }
    }

    fn node(pairs: &[(&str, Value)]) -> Value {
        Value::Node(pairs.iter().map(|(k, v)| ((*k).to_string(), v.clone())).collect())
    }

    /// The vnode that `path` leads to from `node`, if any.
    fn vnode_at<'a>(node: ArchivedNode<'a>, path: &str) -> Option<ArchivedNode<'a>> {
        node.navigate(&VPath::parse(path).unwrap()).unwrap()
    }

    #[test]
    fn scalars_roundtrip() {
        roundtrip(Value::Leaf(Scalar::Null));
        roundtrip(Value::Leaf(Scalar::I64(-42)));
        roundtrip(Value::Leaf(Scalar::Str(String::from("hello"))));
        roundtrip(Value::Leaf(Scalar::Bytes(vec![0, 1, 2, 255])));
    }

    #[test]
    fn lists_and_objects_roundtrip() {
        roundtrip(Value::new_empty_list());
        roundtrip(Value::new_empty_node());
        roundtrip(Value::new_list(vec![
            Value::Leaf(Scalar::U8(1)),
            Value::Leaf(Scalar::U8(2)),
        ]));
        roundtrip(node(&[
            ("age", Value::Leaf(Scalar::U32(30))),
            ("name", Value::Leaf(Scalar::Str(String::from("alice")))),
        ]));
    }

    #[test]
    fn nested_shapes_roundtrip() {
        let value = node(&[
            (
                "scores",
                Value::new_list(vec![Value::Leaf(Scalar::I64(10)), Value::Leaf(Scalar::I64(20))]),
            ),
            (
                "who",
                node(&[
                    ("first", Value::Leaf(Scalar::Str(String::from("a")))),
                    ("last", Value::Leaf(Scalar::Str(String::from("b")))),
                ]),
            ),
        ]);

        roundtrip(value);
    }

    #[test]
    fn a_container_reads_back_however_far_its_children_stand() {
        // In version 2, each of its numbers takes 1 to 4 bytes, which its discriminant tells.
        for (bytes, width) in [(10, 1), (300, 2), (70_000, 3), (17_000_000, 4)] {
            let leaf = Value::Leaf(Scalar::U8(1));
            let object = node(&[("a", leaf.clone()), ("b", leaf.clone())]);
            let far = Value::Leaf(Scalar::Bytes(vec![7; bytes]));
            let value = Value::List(vec![far, object.clone(), leaf.clone()]);

            for layout in Layout::ALL {
                let blob = encode(&value, layout, Depth::default()).unwrap();
                let root = ArchivedValue::new(&blob, Depth::default()).unwrap().root();
                assert!(root.to_value().unwrap() == value, "{layout:?}, {bytes} bytes");

                let held = vnode_at(root, "[1]").unwrap();
                assert_eq!(vnode_at(held, "b").unwrap().to_value().unwrap(), leaf);
                assert_eq!(vnode_at(root, "[2]").unwrap().to_value().unwrap(), leaf);
                assert!(vnode_at(root, "[3]").is_none());

                // The object tells where its list of fields stands, past the far leaf, which its own leaves are not.
                if layout == Layout::V2 {
                    assert_eq!(root.tag().unwrap(), SHORT_LIST | (width - 1));
                    assert_eq!(held.tag().unwrap(), SHORT_OBJECT | (width - 1) << 2);
                }
            }
        }
    }

    #[test]
    fn a_container_reads_back_however_many_children_it_has() {
        for count in [1, 62, 63, 255, 256, 70_000] {
            let leaves = (0..count).map(|n| Value::Leaf(Scalar::U32(n)));
            let list = Value::List(leaves.clone().collect());
            let object = Value::Node((0..count).map(|n| format!("{n:05}")).zip(leaves).collect());
            let last = count - 1;

            for layout in Layout::ALL {
                for (value, at, past) in [
                    (&list, format!("[{last}]"), format!("[{count}]")),
                    (&object, format!("{last:05}"), format!("{count:05}")),
                ] {
                    let blob = encode(value, layout, Depth::default()).unwrap();
                    let root = ArchivedValue::new(&blob, Depth::default()).unwrap().root();

                    assert!(root.to_value().unwrap() == *value, "{layout:?}, {count} children");
                    assert_eq!(
                        vnode_at(root, &at).unwrap().scalar_if_leaf().unwrap(),
                        Some(Scalar::U32(last))
                    );
                    assert!(vnode_at(root, &past).is_none());
                }
            }
        }
    }

    #[test]
    fn navigation_reaches_fields_and_elements_zero_copy() {
        let value = node(&[
            (
                "who",
                node(&[("name", Value::Leaf(Scalar::Str(String::from("alice"))))]),
            ),
            (
                "scores",
                Value::new_list(vec![
                    Value::Leaf(Scalar::I64(10)),
                    Value::Leaf(Scalar::I64(20)),
                    Value::Leaf(Scalar::I64(30)),
                ]),
            ),
        ]);

        for layout in Layout::ALL {
            let blob = encode(&value, layout, Depth::default()).unwrap();
            let view = ArchivedValue::new(&blob, Depth::default()).unwrap();
            let root = view.root();

            assert_eq!(root.kind().unwrap(), NodeKind::Object);

            let name = vnode_at(root, "who/name").unwrap();
            assert_eq!(name.scalar_if_leaf().unwrap(), Some(Scalar::Str(String::from("alice"))));

            let scores = vnode_at(root, "scores").unwrap();
            assert_eq!(scores.kind().unwrap(), NodeKind::List);
            assert_eq!(scores.len_if_list().unwrap(), Some(3));
            assert_eq!(
                vnode_at(scores, "[1]").unwrap().scalar_if_leaf().unwrap(),
                Some(Scalar::I64(20))
            );

            // An absent field, an out-of-range element, and a step into a vnode of another kind lead nowhere.
            for (node, path) in [
                (root, "missing"),
                (scores, "[9]"),
                (root, "[0]"),
                (scores, "name"),
                (name, "x"),
            ] {
                assert!(vnode_at(node, path).is_none(), "{path}");
            }
        }
    }

    #[test]
    fn a_path_is_followed_as_far_as_it_leads() {
        let value = node(&[("list", Value::new_list(vec![Value::Leaf(Scalar::I64(1))]))]);
        for layout in Layout::ALL {
            let blob = encode(&value, layout, Depth::default()).unwrap();
            let root = ArchivedValue::new(&blob, Depth::default()).unwrap().root();

            // How many segments of each path lead somewhere, and what the last vnode on the way holds.
            for (path, steps, last) in [
                ("", 0, value.clone()),
                ("none/x", 0, value.clone()),
                ("list", 1, value.get_value("list").unwrap()),
                ("list[1]/x", 1, value.get_value("list").unwrap()),
                ("list[0]", 2, Value::Leaf(Scalar::I64(1))),
                ("list[0]/x/y", 2, Value::Leaf(Scalar::I64(1))),
            ] {
                let (found, followed) = root.follow(&VPath::parse(path).unwrap(), None).unwrap();

                assert_eq!(followed, steps, "{path}");
                assert_eq!(found.to_value().unwrap(), last, "{path}");
                assert_eq!(found.depth, root.depth.below(steps), "{path}");
            }
        }
    }

    #[test]
    fn a_path_remembers_where_a_vnode_stands_for_the_many_reads_of_a_value_and_not_for_a_single_one() {
        let value = (0..40).fold(Value::Leaf(Scalar::I64(1)), |held, _| Value::List(vec![held]));
        for layout in Layout::ALL {
            let blob = encode(&value, layout, Depth::default()).unwrap();
            let root = ArchivedValue::new(&blob, Depth::default()).unwrap().root();

            let list = (1..40).fold(VPath::root(), |above, _| above.child_index(0));
            let at = list.child_index(0);

            // The paths of a single read may be those of many threads, each of which would write there what it found.
            assert!(root.navigate(&at).unwrap().is_some());
            assert!(!list.remembers());

            let ids = TreeIds::default();
            assert!(root.navigate_in(&at, Some(ids.in_state(0))).unwrap().is_some());
            assert!(list.remembers());
        }
    }

    #[test]
    fn the_reads_of_one_kind_answer_none_on_a_vnode_of_another() {
        let value = node(&[
            ("leaf", Value::Leaf(Scalar::I64(1))),
            (
                "list",
                Value::new_list(vec![Value::Leaf(Scalar::I64(2)), Value::new_empty_node()]),
            ),
            (
                "object",
                node(&[("b", Value::new_empty_list()), ("a", Value::Leaf(Scalar::Null))]),
            ),
        ]);

        for layout in Layout::ALL {
            let blob = encode(&value, layout, Depth::default()).unwrap();
            let view = ArchivedValue::new(&blob, Depth::default()).unwrap();
            let root = view.root();
            let field = |name: &str| vnode_at(root, name).unwrap();

            // Each answers on a vnode of its own kind.
            let list = field("list");
            let object = field("object");
            assert_eq!(list.len_if_list().unwrap(), Some(2));
            assert_eq!(
                object.keys_if_object().unwrap(),
                Some(vec![String::from("a"), String::from("b")])
            );
            assert_eq!(
                root.keys_if_object().unwrap(),
                Some(vec![String::from("leaf"), String::from("list"), String::from("object")])
            );

            // And `None` on a vnode of any other kind, empty containers included.
            let empty_list = vnode_at(object, "b").unwrap();
            let empty_object = vnode_at(list, "[1]").unwrap();
            assert_eq!(empty_list.len_if_list().unwrap(), Some(0));
            assert_eq!(empty_object.keys_if_object().unwrap(), Some(Vec::new()));

            for other in [field("leaf"), object, empty_object] {
                assert_eq!(other.len_if_list().unwrap(), None);
            }

            for other in [field("leaf"), list, empty_list] {
                assert_eq!(other.keys_if_object().unwrap(), None);
            }
        }
    }

    #[test]
    fn a_bad_version_is_rejected() {
        for layout in Layout::ALL {
            let mut blob = encode(&Value::Leaf(Scalar::Null), layout, Depth::default())
                .unwrap()
                .to_vec();

            // That of no layout, that of one to come, and the last one that a byte tells.
            for version in [0, Layout::NEWEST.version() + 1, 0xFF] {
                blob[0] = version;

                assert_matches!(
                    ArchivedValue::new(&blob, Depth::default()).map(drop),
                    Err(AdbError::SchemaMismatch(_)),
                    "{version}"
                );
            }
        }
    }

    #[test]
    fn the_first_byte_of_a_vnode_tells_its_kind_and_its_layout_or_neither() {
        for tag in 0..=u8::MAX {
            let expected = match tag {
                0 => Some((NodeKind::Leaf, Layout::V1)),
                1 => Some((NodeKind::List, Layout::V1)),
                2 => Some((NodeKind::Object, Layout::V1)),
                0x10..=0x1F => Some((NodeKind::List, Layout::V2)),
                0x20..=0x2F => Some((NodeKind::Object, Layout::V2)),
                0x80.. => Some((NodeKind::Leaf, Layout::V2)),
                _ => None,
            };

            let blob = [0, 0, 0, 0, 0, tag];
            let node = ArchivedValue::with_root(&blob, HEADER_LEN as u32, Depth::default()).root();
            match expected {
                Some((kind, layout)) => {
                    assert_eq!(node.kind().unwrap(), kind, "{tag:#04x}");
                    assert_eq!(node.layout().unwrap(), layout, "{tag:#04x}");
                }
                None => assert_corrupt(node.kind()),
            }
        }
    }

    #[test]
    fn a_truncated_blob_is_rejected() {
        for layout in Layout::ALL {
            let blob = encode(&node(&[("a", Value::Leaf(Scalar::I64(1)))]), layout, Depth::default()).unwrap();

            assert!(decode(&blob[..blob.len() - 1], Depth::default()).is_err());

            // One that holds no more than a part of the header holds no root.
            for len in 0..HEADER_LEN {
                assert_matches!(
                    ArchivedValue::new(&blob[..len], Depth::default()).map(drop),
                    Err(AdbError::Corrupt(_)),
                    "{len}"
                );
            }

            // Nor does a list whose last element is cut out tell its length, which a caller would make room for.
            let list = Value::List(vec![Value::Leaf(Scalar::Null); 3]);
            let blob = encode(&list, layout, Depth::default()).unwrap();
            let cut = ArchivedValue::new(&blob[..blob.len() - 1], Depth::default()).unwrap();
            assert_corrupt(cut.root().len_if_list());
        }
    }

    /// The error of a read of a corrupted value.
    #[track_caller]
    fn assert_corrupt<T>(read: AdbResult<T>) {
        assert_matches!(read.map(drop), Err(AdbError::Corrupt(_)));
    }

    #[test]
    fn a_step_leads_to_a_vnode_that_stands_before_the_one_it_leaves() {
        let text = Value::Leaf(Scalar::Str(String::from("ab")));

        for (layout, here) in [(Layout::V1, 13), (Layout::V2, 9)] {
            // The leaf, at 5, then the list, at `here`, whose only offset leads to the leaf, to the list itself,
            // or past it.
            let list = |off: u32| {
                NodeEncoder::blob(layout, Depth::default(), |enc| {
                    enc.begin()?;
                    enc.leaf(&Scalar::Str(String::from("ab")))?;

                    Ok(enc.list(&[off]))
                })
            };

            let sound = list(5).unwrap();
            assert_eq!(
                decode(&sound, Depth::default()).unwrap(),
                Value::List(vec![text.clone()])
            );

            for off in [here, here + 1, u32::MAX] {
                let blob = list(off).unwrap();
                let root = ArchivedValue::new(&blob, Depth::default()).unwrap().root();
                assert_eq!(root.offset(), here);

                assert_eq!(root.len_if_list().unwrap(), Some(1));
                assert_corrupt(root.navigate(&VPath::root().child_index(0)));
                assert_corrupt(root.check());
            }
        }
    }

    #[test]
    fn a_step_leads_no_deeper_than_the_database_takes_a_value() {
        for layout in Layout::ALL {
            // A leaf in `depth` lists, one in the other, stored where the limit was higher.
            let lists = |depth: u32| {
                NodeEncoder::blob(layout, Depth::unlimited(), |enc| {
                    for _ in 0..depth {
                        enc.begin()?;
                    }

                    let innermost = enc.leaf(&Scalar::Null)?;

                    Ok((0..depth).fold(innermost, |child, _| enc.list(&[child])))
                })
                .unwrap()
            };

            let steps = |count: u32| (0..count).fold(VPath::root(), |at, _| at.child_index(0));

            for max in [0, 1, 128, 200] {
                let depth = Depth::root(max);
                assert!(decode(&lists(max), depth).is_ok());

                // The value reads down to the limit, and is told to be too deep past it, not to be corrupted.
                let blob = lists(max + 1);
                let root = ArchivedValue::new(&blob, depth).unwrap().root();
                assert!(root.navigate(&steps(max)).unwrap().is_some());

                for refused in [root.navigate(&steps(max + 1)).map(drop), root.to_value().map(drop)] {
                    assert_matches!(refused, Err(AdbError::TooDeep { max_depth }) if max_depth == max);
                }
            }
        }
    }

    #[test]
    fn a_read_ends_whichever_bit_of_a_value_flips() {
        let value = node(&[
            (
                "list",
                Value::new_list(vec![
                    Value::Leaf(Scalar::I64(1)),
                    Value::Leaf(Scalar::Str(String::from("text"))),
                    Value::Leaf(Scalar::Null),
                    Value::new_empty_node(),
                ]),
            ),
            (
                "object",
                node(&[
                    ("a", Value::Leaf(Scalar::Bytes(vec![1, 2, 3]))),
                    ("b", Value::Leaf(Scalar::Duration(jiff::SignedDuration::from_secs(90)))),
                    ("c", Value::Leaf(Scalar::F64(1.5))),
                ]),
            ),
            // In version 2, one list of fields, then two that borrow some of its names.
            (
                "people",
                Value::new_list(vec![
                    node(&[
                        ("email", Value::Leaf(Scalar::Null)),
                        ("name", Value::Leaf(Scalar::Null)),
                    ]),
                    node(&[
                        ("email", Value::Leaf(Scalar::Null)),
                        ("nickname", Value::Leaf(Scalar::Null)),
                    ]),
                    node(&[
                        ("name", Value::Leaf(Scalar::Null)),
                        ("nickname", Value::Leaf(Scalar::Null)),
                    ]),
                ]),
            ),
        ]);
        assert_ends_whichever_bit_flips(&value, &["list[1]", "people[2]/nickname"]);

        // More fields than a list of them holds the prints of, the names of which take more than 255 bytes:
        // two for each of the numbers that tell where they end, and so twice the count, in a `usize` of 32 bits too.
        let many = (0..70).map(|n| (format!("name_{n:02}"), Value::Leaf(Scalar::Null)));
        assert_ends_whichever_bit_flips(&Value::Node(many.collect()), &["name_40"]);
    }

    /// Asserts that each read of `value` ends with a value or an error, whichever of its bits flips:
    /// of the whole of it, and of the vnodes at `paths`.
    #[track_caller]
    fn assert_ends_whichever_bit_flips(value: &Value, paths: &[&str]) {
        let paths: Vec<VPath> = paths.iter().map(|path| VPath::parse(path).unwrap()).collect();
        let read = |blob: &[u8], depth| {
            let view = ArchivedValue::new(blob, depth)?;
            let root = view.root();
            for at in &paths {
                view.leaf_span(at, None)?;

                // The names of each object on the way, which a list may borrow.
                if let Some(above) = at.parent()
                    && let Some(holder) = root.navigate(&above)?
                {
                    holder.keys_if_object()?;
                }
            }
            root.check()?;

            root.to_value()
        };

        // Whatever the limit: no value of so few bytes is nested deeper than a stack goes.
        for layout in Layout::ALL {
            let sound = encode(value, layout, Depth::default()).unwrap();
            assert_eq!(read(&sound, Depth::default()).unwrap(), *value);

            for blob in flipped(&sound) {
                for depth in [Depth::default(), Depth::unlimited()] {
                    assert_matches!(
                        read(&blob, depth),
                        Ok(_) | Err(AdbError::Corrupt(_)) | Err(AdbError::SchemaMismatch(_))
                    );
                }
            }
        }
    }
}
