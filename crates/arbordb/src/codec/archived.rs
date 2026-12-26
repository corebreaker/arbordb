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
    read::{find, read_name, read_table, read_u8, read_u32, walk_name},
    Depth,
    Reader,
};

use crate::{
    data::Scalar,
    error::{AdbError, AdbResult},
    vnode::NodeKind,
    path::{Segment, VPath},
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
    pub(crate) fn leaf_scalar_span(&self, at: &VPath) -> AdbResult<Option<(usize, usize)>> {
        match self.root().navigate(at)? {
            Some(node) => node.leaf_scalar_span(),
            None => Ok(None),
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
    #[cfg(feature = "serde")]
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
    /// `None` if a segment leads nowhere.
    #[inline]
    pub(crate) fn navigate(self, at: &VPath) -> AdbResult<Option<ArchivedNode<'a>>> {
        let (node, steps) = self.follow(at)?;

        Ok((steps == at.len()).then_some(node))
    }

    /// Follows a [`VPath`] from this vnode as far as it leads, returning the last vnode on the way,
    /// and how many of its segments lead there: all of them, unless one leads nowhere.
    ///
    /// It takes no more stack at each step down: how deep the vnode stands is checked once, on arrival.
    #[inline]
    pub(crate) fn follow(self, at: &VPath) -> AdbResult<(ArchivedNode<'a>, usize)> {
        let (off, steps) = self.walk_along(at)?;
        let depth = self.depth.below(steps);
        depth.check()?;

        let last = ArchivedNode {
            blob: self.blob,
            off,
            depth,
        };

        Ok((last, steps))
    }

    /// The offset of the vnode that [`follow`](Self::follow) returns, and how many segments of `at` lead there:
    /// what the walk alone changes. The whole vnode, handed back through memory, would slow each read by a tenth.
    fn walk_along(self, at: &VPath) -> AdbResult<(u32, usize)> {
        let mut node = self;
        let mut steps = 0;
        for segment in at.segments() {
            // An index leads to an element of a list, and a name, found by binary search, to a field of an object.
            node.off = match (node.tag()?, segment) {
                (LIST, Segment::Index(index)) => {
                    let table: &[Element] = node.table()?;
                    let Some(entry) = table.get(*index as usize) else {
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

        Ok((node.off, steps))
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

    /// Whether this vnode's subtree holds `value`, as [`to_value`](Self::to_value) would return it:
    /// a vnode of the same kind at each place, each list holding the same elements in the same order,
    /// each object the same fields, and each leaf the same scalar, byte for byte —
    /// so that `-0.0` is not `0.0`, and a NaN is itself.
    /// It decodes nothing, and stops at the first difference.
    pub(crate) fn holds(&self, value: &Value) -> AdbResult<bool> {
        self.holds_with(value, &mut Vec::new())
    }

    /// [`holds`](Self::holds), encoding each scalar of `value` into `scratch`, a buffer reused from leaf to leaf.
    fn holds_with(&self, value: &Value, scratch: &mut Vec<u8>) -> AdbResult<bool> {
        match (self.tag()?, value) {
            (LEAF, Value::Leaf(scalar)) => {
                scratch.clear();
                scalar.encode(scratch);

                // A scalar's encoding delimits itself:
                // the bytes after the tag start with the encoding of `scalar` only when they encode `scalar`.
                let encoded: &[u8] = scratch;

                Ok(self.body().starts_with(encoded))
            }
            (LIST, Value::List(items)) => {
                let table: &[Element] = self.table()?;
                if table.len() != items.len() {
                    return Ok(false);
                }

                for (entry, item) in table.iter().zip(items) {
                    if !self.child(entry)?.holds_with(item, scratch)? {
                        return Ok(false);
                    }
                }

                Ok(true)
            }
            (NODE, Value::Node(fields)) => {
                let table: &[Field] = self.table()?;
                if table.len() != fields.len() {
                    return Ok(false);
                }

                // The entry table is sorted by name bytes, as a `BTreeMap` of `String`s orders its keys.
                for (entry, (name, field)) in table.iter().zip(fields) {
                    if read_name(self.blob, entry)? != name.as_bytes()
                        || !self.child(entry)?.holds_with(field, scratch)?
                    {
                        return Ok(false);
                    }
                }

                Ok(true)
            }
            _ => Ok(false),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::codec::{encode, flipped, layout::HEADER_LEN, NodeEncoder};

    use std::assert_matches;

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
            let (found, followed) = root.follow(&VPath::parse(path).unwrap()).unwrap();

            assert_eq!(followed, steps, "{path}");
            assert_eq!(found.to_value().unwrap(), last, "{path}");
            assert_eq!(found.depth, root.depth.below(steps), "{path}");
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
    fn a_vnode_holds_a_value_only_when_each_vnode_and_each_scalar_matches_it() {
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

        let blob = encode(&value, Depth::default()).unwrap();
        let view = ArchivedValue::new(&blob, Depth::default()).unwrap();
        let root = view.root();

        // The value it was encoded from, a NaN included, though a NaN is not equal to itself, and its parts as well.
        let list = vnode_at(root, "list").unwrap();

        assert!(root.holds(&value).unwrap());
        assert!(list.holds(&value.get_value("list").unwrap()).unwrap());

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
        ];

        for variant in variants {
            assert!(!root.holds(&variant).unwrap(), "{variant:?}");
        }

        assert!(!root.holds(&Value::Leaf(Scalar::Null)).unwrap());
    }

    #[test]
    fn a_bad_version_is_rejected() {
        let mut blob = encode(&Value::Leaf(Scalar::Null), Depth::default()).unwrap();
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
            assert_corrupt(root.holds(&Value::List(vec![text.clone()])));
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
                    root.holds(&value)?;
                    root.navigate(&at)?;
                    root.check()?;
                    view.leaf_scalar_span(&at)?;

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
