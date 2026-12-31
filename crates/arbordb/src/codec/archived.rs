//! ArborDb's own zero-copy value format — its answer to rkyv, specialised for a
//! [`Value`] and free of any alignment requirement.
//!
//! [`encode`](super::encode) serialises a `Value` into one self-contained blob laid out with
//! **offset tables**, so any field or element is reached by following an offset
//! rather than by decoding what comes before it:
//!
//! - a **leaf** is the scalar's own byte codec ([`Scalar::encode`]);
//! - a **list** is a `count` followed by that many child offsets (an O(1) jump to element `i`);
//! - an **object** is a `count` followed by that many `(name, name len, child)` entries, kept name-sorted so a field is
//!   found by binary search.
//!
//! Every offset is absolute from the blob start, so the tree is laid out
//! children-first with the root last; a 5-byte header (`version` + root offset)
//! opens the blob. An [`ArchivedValue`] borrows the blob bytes wherever they lie —
//! on the read path, the engine's page itself, or the table's cached copy of a small
//! entry — and navigates them in place: every multi-byte read is an explicit
//! `from_be_bytes` over an unaligned slice, so nothing needs copying into an aligned
//! buffer first (rkyv's cost that this format avoids).
//!
//! Nothing says that a blob holds what `encode` wrote: each read checks what it is about to follow
//! (see [`bounds`](super::bounds)), so that a corrupted blob fails it with [`AdbError::Corrupt`].

use super::{
    bounds::{leads_back, Unread},
    layout::{Element, Field, FORMAT_VERSION, LEAF, LIST, NODE},
    read::{find, read_table, read_u8, read_u32, walk_name},
    Depth,
    Reader,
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

        if version != FORMAT_VERSION {
            return Err(AdbError::SchemaMismatch(format!(
                "value blob format version {version}, expected {FORMAT_VERSION}"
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

    /// If `at` lands on a leaf, the byte range `(offset, len)` of its encoded scalar
    /// within the blob — the span a same-width overwrite may patch in place. `None`
    /// if the path is absent or does not land on a leaf.
    /// `tree` tells the value from any other, as for [`ArchivedNode::navigate_in`].
    pub(crate) fn leaf_scalar_span(
        &self,
        at: &VPath,
        tree: Option<TreeState<'_>>,
    ) -> AdbResult<Option<(usize, usize)>> {
        match self.root().navigate_in(at, tree)? {
            Some(node) => node.leaf_scalar_span(),
            None => Ok(None),
        }
    }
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

    /// The loop of every read of a stored value. Each step goes on, or leaves the loop, from where it finds out:
    /// were it a function that returns an `Option`, in a `Result`, each read would take a tenth more time.
    #[inline(always)]
    fn down(self, vnode: u32, segments: &[Segment]) -> AdbResult<Arrival> {
        let mut node = ArchivedNode {
            off: vnode,
            ..*self.root
        };

        let mut steps = 0;
        for segment in segments {
            // An index leads to an element of a list, and a name, found by binary search, to a field of an object.
            node.off = match (node.tag()?, segment) {
                (LIST, Segment::Index(index)) => {
                    let table: &[Element] = node.table()?;
                    let Some(entry) = table.get(position(*index)) else {
                        break;
                    };

                    node.step(entry)?
                }
                (NODE, Segment::Name(name)) => {
                    let table: &[Field] = node.table()?;
                    let Some(entry) = find(node.blob, table, name.as_str())? else {
                        break;
                    };

                    node.step(entry)?
                }
                _ => break,
            };

            steps += 1;
        }

        Ok(Arrival {
            vnode: node.off,
            steps,
        })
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

    /// The discriminant of this vnode, its first byte.
    #[inline]
    fn tag(&self) -> AdbResult<u8> {
        read_u8(self.blob, self.off as usize)
    }

    /// The kind of this vnode.
    pub(crate) fn kind(&self) -> AdbResult<NodeKind> {
        match self.tag()? {
            LEAF => Ok(NodeKind::Leaf),
            LIST => Ok(NodeKind::List),
            NODE => Ok(NodeKind::Object),
            other => Err(AdbError::Corrupt(format!("unknown value vnode tag {other}"))),
        }
    }

    /// What follows the discriminant of this vnode: the encoding of its scalar, when it is a leaf.
    #[inline]
    pub(super) fn body(&self) -> &'a [u8] {
        self.blob.get(self.off as usize + 1..).unwrap_or_default()
    }

    /// The table of this vnode, a container: an entry for each of its children.
    #[inline]
    pub(super) fn table<const N: usize>(&self) -> AdbResult<&'a [[u8; N]]> {
        read_table(self.blob, self.off as usize + 1)
    }

    /// The offset of the child of this vnode that `entry`, an entry of its table, ends with:
    /// every step down a value is taken here.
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

    /// The child of this vnode that `entry`, an entry of its table, leads to, for a walk that goes on from there.
    ///
    /// One that stands deeper than the database takes a value is refused, since the walk could overflow the stack
    /// there: the value may be sound, stored where the limit was higher.
    #[inline]
    pub(super) fn child<const N: usize>(&self, entry: &[u8; N]) -> AdbResult<ArchivedNode<'a>> {
        Ok(ArchivedNode {
            blob:  self.blob,
            off:   self.step(entry)?,
            depth: self.depth.down()?,
        })
    }

    /// The name of the field of this object that `entry`, an entry of its table, stands for,
    /// on a walk that takes its bytes out of `unread`.
    #[inline]
    pub(super) fn walk_name(&self, entry: &Field, unread: &Unread) -> AdbResult<&'a str> {
        walk_name(self.blob, entry, unread)
    }

    /// A reader at the start of this leaf's scalar if it is a leaf, or `None` otherwise — reading the
    /// discriminant byte **once**, unlike a `kind()` then `scalar()` pair.
    #[inline]
    pub(crate) fn leaf(&self) -> AdbResult<Option<Reader<'a>>> {
        if self.tag()? != LEAF {
            return Ok(None);
        }

        Ok(Some(Reader::new(self.body())))
    }

    /// Whether this vnode is a `Null` leaf, which it tells without decoding the scalar of any other.
    #[cfg(feature = "serde")]
    pub(crate) fn is_null(&self) -> AdbResult<bool> {
        Ok(self.tag()? == LEAF && Scalar::is_encoded_null(self.body()))
    }

    /// This leaf's scalar (materialising strings/bytes) if it is a leaf, or `None` otherwise.
    /// The hot scalar read (`get`) goes through this.
    pub(crate) fn scalar_if_leaf(&self) -> AdbResult<Option<Scalar>> {
        match self.leaf()? {
            Some(mut reader) => Scalar::decode(&mut reader).map(Some),
            None => Ok(None),
        }
    }

    /// If this is a leaf, the byte range `(offset, len)` of its encoded scalar within
    /// the blob — the bytes right after the leaf discriminant. `None` for a non-leaf.
    ///
    /// The length is measured by decoding the scalar, so it holds for both the
    /// fixed-width scalars and the length-prefixed ones (strings, bytes, bignums).
    fn leaf_scalar_span(&self) -> AdbResult<Option<(usize, usize)>> {
        let Some(mut reader) = self.leaf()? else {
            return Ok(None);
        };

        Scalar::decode(&mut reader)?;

        Ok(Some((self.off as usize + 1, reader.position())))
    }

    /// The number of elements if this is a list vnode, or `None` otherwise —
    /// reading the discriminant byte **once**, which a `kind()` first would read twice.
    #[inline]
    pub(crate) fn len_if_list(&self) -> AdbResult<Option<usize>> {
        if self.tag()? != LIST {
            return Ok(None);
        }

        let table: &[Element] = self.table()?;

        Ok(Some(table.len()))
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
        if self.tag()? != NODE {
            return Ok(None);
        }

        let table: &[Field] = self.table()?;
        let unread = Unread::new(self.blob_len());

        let mut names = Vec::with_capacity(table.len());
        for entry in table {
            names.push(self.walk_name(entry, &unread)?.to_string());
        }

        Ok(Some(names))
    }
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
        let blob = encode(&value, Depth::default()).unwrap();

        assert_eq!(decode(&blob, Depth::default()).unwrap(), value);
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

        let blob = encode(&value, Depth::default()).unwrap();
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

    #[test]
    fn a_path_is_followed_as_far_as_it_leads() {
        let value = node(&[("list", Value::new_list(vec![Value::Leaf(Scalar::I64(1))]))]);
        let blob = encode(&value, Depth::default()).unwrap();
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

    #[test]
    fn a_path_remembers_where_a_vnode_stands_for_the_many_reads_of_a_value_and_not_for_a_single_one() {
        let value = (0..40).fold(Value::Leaf(Scalar::I64(1)), |held, _| Value::List(vec![held]));
        let blob = encode(&value, Depth::default()).unwrap();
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

        let blob = encode(&value, Depth::default()).unwrap();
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

    #[test]
    fn a_bad_version_is_rejected() {
        let mut blob = encode(&Value::Leaf(Scalar::Null), Depth::default()).unwrap().to_vec();
        blob[0] = 0xFF;

        assert_matches!(
            ArchivedValue::new(&blob, Depth::default()).map(drop),
            Err(AdbError::SchemaMismatch(_))
        );
    }

    #[test]
    fn a_truncated_blob_is_rejected() {
        let blob = encode(&node(&[("a", Value::Leaf(Scalar::I64(1)))]), Depth::default()).unwrap();

        assert!(decode(&blob[..blob.len() - 1], Depth::default()).is_err());

        // One that holds no more than a part of the header holds no root.
        for len in 0..HEADER_LEN {
            assert_matches!(
                ArchivedValue::new(&blob[..len], Depth::default()).map(drop),
                Err(AdbError::Corrupt(_)),
                "{len}"
            );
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

        // The leaf, at 5, then the list, at 13, whose only offset leads to the leaf, to the list itself, or past it.
        let list = |off: u32| {
            NodeEncoder::blob(Depth::default(), |enc| {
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

        for off in [13, 14, u32::MAX] {
            let blob = list(off).unwrap();
            let root = ArchivedValue::new(&blob, Depth::default()).unwrap().root();

            assert_eq!(root.len_if_list().unwrap(), Some(1));
            assert_corrupt(root.navigate(&VPath::root().child_index(0)));
            assert_corrupt(root.check());
        }
    }

    #[test]
    fn a_step_leads_no_deeper_than_the_database_takes_a_value() {
        // A leaf in `depth` lists, one in the other, stored where the limit was higher.
        let lists = |depth: u32| {
            NodeEncoder::blob(Depth::unlimited(), |enc| {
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
        ]);

        // Whatever the limit: no value of so few bytes is nested deeper than a stack goes.
        let at = VPath::parse("list[1]").unwrap();
        for blob in flipped(&encode(&value, Depth::default()).unwrap()) {
            for depth in [Depth::default(), Depth::unlimited()] {
                let read = ArchivedValue::new(&blob, depth).and_then(|view| {
                    let root = view.root();
                    root.navigate(&at)?;
                    root.check()?;
                    view.leaf_scalar_span(&at, None)?;

                    root.to_value()
                });

                assert_matches!(
                    read,
                    Ok(_) | Err(AdbError::Corrupt(_)) | Err(AdbError::SchemaMismatch(_))
                );
            }
        }
    }
}
