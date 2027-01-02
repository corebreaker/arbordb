//! [`NodeEncoder`] — the one writer of value blobs, laid out as [`archived`](super::archived) reads them.
//!
//! A blob is written from a [`Value`], from a typed value ([`AData::encode_node`](crate::data::AData::encode_node)),
//! from the one that a `store` built in memory ([`Tree`](crate::access::Tree)), or from one that Serde serializes.
//! Whatever it comes from, each of its vnodes is written here, the children of a container before it,
//! and returns its offset, which the container records.
//!
//! A value nested deeper than the database takes one ([`Depth`]) is so refused here, wherever it comes from:
//! a store never writes what a read of the same database would refuse.

use super::{
    layout::{Widths, HEADER_LEN, LIST, NODE, SHORT_LIST, SHORT_OBJECT},
    leaf::{put_bytes_leaf, put_leaf, put_text_leaf},
    numbers::{put_number, put_numbers, width_of},
    put_u32,
    refused::Refused,
    shared::SharedNames,
    Depth,
    Layout,
    ValueBlob,
};

use crate::{
    data::{Needs, Scalar},
    error::{AdbError, AdbResult},
    path::Segment,
    value::Value,
};

/// The room that a blob has from the start, in bytes: that of most structs, which so grows no more.
const FIRST_ROOM: usize = 256;

/// Serialises `value`, whose root stands at `depth`, into a self-contained value blob, laid out as `layout`.
pub(crate) fn encode(value: &Value, layout: Layout, depth: Depth) -> AdbResult<ValueBlob> {
    NodeEncoder::blob(layout, depth, |enc| enc.value(value))
}

/// Writes the bytes that a value is stored as, one vnode after the other:
/// [`AData::encode_node`](crate::data::AData::encode_node) writes a value into it.
///
/// Each call that writes a vnode returns its offset, for the container that holds it to take.
/// So all that a container holds is written before it:
///
/// - a scalar takes one call ([`leaf`](Self::leaf));
/// - a list [begins](Self::begin), its elements come in order, and [`list`](Self::list) ends it;
/// - an object begins too, its fields come in the order of their names, and [`object`](Self::object) ends it.
///
/// An element or a field is most often written by its own type, through the `encode_node` of that one.
/// Give an offset to one container alone, and once: bytes that lead twice to one vnode are damaged.
/// Where a call fails, pass its error on: the value cannot be written.
///
/// # Panics
///
/// Each container that begins must end, and none may end that has not begun:
/// otherwise the store panics, once the whole value is written at the latest.
pub struct NodeEncoder {
    /// The blob being built.
    buf:     Vec<u8>,
    /// The version of its layout.
    layout:  Layout,
    /// The names that it holds so far, for the objects that come next to share, in version 2.
    names:   SharedNames,
    /// Where the next vnode stands: one step further down for each container that has begun and not ended yet.
    depth:   Depth,
    /// What the leaves written so far need of a release that reads them.
    needs:   Needs,
    /// The first vnode that could not be written, if any, for which the value is refused.
    refused: Option<Box<Refused>>,
}

impl NodeEncoder {
    /// Builds a value blob: `emit` writes the vnodes of the value, its root last, and returns the offset of the root,
    /// which stands at `depth`. The format of the database tells its `layout`.
    pub(crate) fn blob(
        layout: Layout,
        depth: Depth,
        emit: impl FnOnce(&mut Self) -> AdbResult<u32>,
    ) -> AdbResult<ValueBlob> {
        // The header holds the offset of the root, known only once the root is written.
        let mut buf = Vec::with_capacity(FIRST_ROOM);
        buf.push(layout.version());
        put_u32(&mut buf, 0);

        let mut enc = Self {
            buf,
            layout,
            names: SharedNames::default(),
            depth,
            needs: Needs::NONE,
            refused: None,
        };

        let root = emit(&mut enc);

        enc.end(root, depth)
    }

    /// Ends the blob of a value whose root stands at the offset `root`, unless it failed, and at `depth`.
    ///
    /// It is no part of [`blob`](Self::blob), which is compiled anew for each type that a crate stores.
    fn end(mut self, root: AdbResult<u32>, depth: Depth) -> AdbResult<ValueBlob> {
        let root = root?;

        // A container left open has each vnode after it stand one step too deep: past the limit, in a long list.
        assert!(
            self.depth == depth,
            "a list or an object began that neither `NodeEncoder::list` nor `NodeEncoder::object` ended"
        );

        if let Some(refused) = self.refused {
            return Err(refused.into_error());
        }

        self.buf[1..HEADER_LEN].copy_from_slice(&root.to_be_bytes());

        Ok(ValueBlob::new(self.buf, self.needs))
    }

    /// Where the next vnode stands.
    pub(crate) fn depth(&self) -> Depth {
        self.depth
    }

    /// Writes a leaf that holds `scalar`, and returns its offset.
    ///
    /// Fails with [`TooDeep`](crate::AdbError::TooDeep) where it would stand deeper than the database takes a value.
    pub fn leaf(&mut self, scalar: &Scalar) -> AdbResult<u32> {
        let off = self.leaf_of(|buf, layout| put_leaf(buf, layout, scalar))?;
        self.needs |= scalar.needs();

        Ok(off)
    }

    /// Writes a leaf that holds `text`, as [`leaf`](Self::leaf) writes a [`Scalar::Str`],
    /// which would take a copy of it first.
    /// Public only so that the code the derive generates can write the tag of a variant from the user's crate;
    /// it is **not** part of the stable API.
    #[doc(hidden)]
    pub fn text(&mut self, text: &str) -> AdbResult<u32> {
        self.leaf_of(|buf, layout| put_text_leaf(buf, layout, text))
    }

    /// Writes a leaf that holds `bytes`, as [`leaf`](Self::leaf) writes a [`Scalar::Bytes`],
    /// which would take a copy of them first.
    pub(crate) fn bytes(&mut self, bytes: &[u8]) -> AdbResult<u32> {
        self.leaf_of(|buf, layout| put_bytes_leaf(buf, layout, bytes))
    }

    /// Writes a leaf, which `put` appends to the blob, and returns its offset.
    #[inline]
    fn leaf_of(&mut self, put: impl FnOnce(&mut Vec<u8>, Layout)) -> AdbResult<u32> {
        self.depth.check()?;

        let off = self.offset();
        put(&mut self.buf, self.layout);

        Ok(off)
    }

    /// Refuses the vnode that was to be written here, with `error`, whose path starts at that vnode,
    /// and returns the offset of a `Null` leaf, which stands in its place.
    ///
    /// The value goes on, so that the containers which hold the vnode tell the path to it
    /// (see [`refused`](super::refused)). Then [`blob`](Self::blob) fails, with the path from the root:
    /// that of the first vnode refused, if there are several.
    #[cold]
    pub(crate) fn refuse(&mut self, error: AdbError) -> u32 {
        let leaf = self.offset();
        put_leaf(&mut self.buf, self.layout, &Scalar::Null);

        if self.refused.is_none() {
            self.refused = Some(Box::new(Refused::new(error, leaf)));
        }

        leaf
    }

    /// Begins a list or an object, before anything that it holds is written:
    /// each vnode then stands one step below it, until [`list`](Self::list) or [`object`](Self::object) ends it.
    ///
    /// Fails with [`TooDeep`](crate::AdbError::TooDeep) where it would stand deeper than the database takes a value.
    pub fn begin(&mut self) -> AdbResult<()> {
        self.depth.check()?;
        self.depth = self.depth.below(1);

        Ok(())
    }

    /// Ends, as a list, the container that [`begin`](Self::begin) began last: writes it, and returns its offset.
    /// `children` are the offsets of its elements, in order.
    ///
    /// # Panics
    ///
    /// Panics where there is no container to end.
    pub fn list(&mut self, children: &[u32]) -> u32 {
        self.list_of(children.iter().copied())
    }

    /// Ends, as a list, the container that began last, as [`list`](Self::list) does.
    pub(crate) fn list_of(&mut self, mut children: impl ExactSizeIterator<Item = u32> + Clone) -> u32 {
        self.depth = self.depth.above();

        let off = self.offset();
        let count = children.len() as u32;
        match self.layout {
            Layout::V1 => {
                self.buf.push(LIST);
                put_u32(&mut self.buf, count);
                put_numbers(&mut self.buf, size_of::<u32>(), children.clone());
            }
            Layout::V2 => {
                self.put_short(SHORT_LIST, count, off, children.clone());
            }
        }

        if let Some(refused) = &mut self.refused {
            refused.held_by(off, |held| {
                let index = children.position(|child| child == held)?;

                Some(Segment::Index(index as u64))
            });
        }

        off
    }

    /// Ends, as an object, the container that [`begin`](Self::begin) began last: writes it, and returns its offset.
    /// `entries` tell the name of each of its fields, then its offset. They MUST go in the order of the names,
    /// as `str` compares them, and hold each name once:
    /// a read may look for a field by halves, and misses one that stands out of order.
    ///
    /// # Panics
    ///
    /// Panics where there is no container to end,
    /// and, in a build with debug assertions, where the names are out of order, or one is there twice.
    pub fn object(&mut self, entries: &[(&str, u32)]) -> u32 {
        self.object_of(entries.iter().copied())
    }

    /// Ends, as an object, the container that began last, as [`object`](Self::object) does,
    /// where a type declares the names of its fields, `names`:
    /// `children` are their offsets, as many, in the same order.
    /// Public only so that the code the derive generates can end a struct from the user's crate;
    /// it is **not** part of the stable API.
    ///
    /// The objects of the type share their names, which the address of `names` alone tells them by.
    #[doc(hidden)]
    pub fn object_named(&mut self, names: &'static [&'static str], children: &[u32]) -> u32 {
        let entries = names.iter().copied().zip(children.iter().copied());

        match self.layout {
            Layout::V1 => self.long_object(entries),
            Layout::V2 => self.short_object(entries, |shared, buf, _| shared.declared_fields(buf, names)),
        }
    }

    /// Ends, as an object, the container that began last, as [`object`](Self::object) does.
    pub(crate) fn object_of<'n>(&mut self, entries: impl ExactSizeIterator<Item = (&'n str, u32)> + Clone) -> u32 {
        match self.layout {
            Layout::V1 => self.long_object(entries),
            Layout::V2 => self.short_object(entries, |shared, buf, entries| {
                shared.fields(buf, entries.map(|(name, _)| name))
            }),
        }
    }

    /// Ends, as an object of version 1, the container that began last:
    /// apart, so that one of version 2 is no slower for it.
    #[inline(never)]
    fn long_object<'n>(&mut self, entries: impl ExactSizeIterator<Item = (&'n str, u32)> + Clone) -> u32 {
        self.object_with(entries, Self::put_object)
    }

    /// Ends, as an object of version 2, the container that began last:
    /// `fields` gives its list of fields, out of the names that the value shares, and of its entries.
    #[inline(always)]
    fn short_object<'n, E: ExactSizeIterator<Item = (&'n str, u32)> + Clone>(
        &mut self,
        entries: E,
        fields: impl FnOnce(&mut SharedNames, &mut Vec<u8>, E) -> u32,
    ) -> u32 {
        self.object_with(entries, |enc, entries| {
            let fields = fields(&mut enc.names, &mut enc.buf, entries.clone());
            let off = enc.offset();
            enc.put_short(SHORT_OBJECT, fields, off, entries.map(|(_, child)| child));

            off
        })
    }

    /// Ends, as an object, the container that began last, which `put` writes, and returns the offset of.
    #[inline(always)]
    fn object_with<'n, E: ExactSizeIterator<Item = (&'n str, u32)> + Clone>(
        &mut self,
        mut entries: E,
        put: impl FnOnce(&mut Self, E) -> u32,
    ) -> u32 {
        debug_assert!(
            entries.clone().is_sorted_by(|(name, _), (next, _)| name < next),
            "the fields of an object go in the order of their names, each there once: {:?}",
            entries.clone().map(|(name, _)| name).collect::<Vec<_>>()
        );

        self.depth = self.depth.above();

        let off = put(self, entries.clone());

        if let Some(refused) = &mut self.refused {
            refused.held_by(off, |held| {
                let (name, _) = entries.find(|(_, child)| *child == held)?;

                Some(Segment::Name(name.into()))
            });
        }

        off
    }

    /// Writes an object of version 1, whose fields are `entries`, and returns its offset.
    fn put_object<'n>(&mut self, entries: impl ExactSizeIterator<Item = (&'n str, u32)> + Clone) -> u32 {
        // The bytes of the names come first, one after the other, then the vnode.
        // A `for` would look at each name twice, the second time to tell whether the entries end there.
        let mut name_off = self.offset();
        entries
            .clone()
            .for_each(|(name, _)| self.buf.extend_from_slice(name.as_bytes()));

        let off = self.offset();
        self.buf.push(NODE);
        put_u32(&mut self.buf, entries.len() as u32);

        let table = entries.flat_map(|(name, child_off)| {
            let entry = [name_off, name.len() as u32, child_off];
            name_off += name.len() as u32;

            entry
        });
        put_numbers(&mut self.buf, size_of::<u32>(), table);

        off
    }

    /// Writes, at the offset `off`, where the blob ends, a container of version 2:
    /// its discriminant, which starts from `tag`, then `head`, its first number,
    /// then how far before it each of `children`, the offsets of what it holds, stands.
    #[inline]
    fn put_short(&mut self, tag: u8, head: u32, off: u32, children: impl ExactSizeIterator<Item = u32> + Clone) {
        // An offset that leads no child before the container makes a distance that no read follows.
        let distances = children.map(|child| off.wrapping_sub(child));
        let widths = Widths {
            head: width_of(head),
            each: width_of(distances.clone().max().unwrap_or_default()),
        };

        self.buf.push(tag | widths.bits());
        put_number(&mut self.buf, head, widths.head);
        put_numbers(&mut self.buf, widths.each, distances);
    }

    /// Emits through `emit` a child of the container that began last, returning its offset.
    ///
    /// A failure ends the containers that `emit` began: a `Serialize` may write another child in place of one it failed
    /// on.
    #[cfg(feature = "serde")]
    pub(crate) fn child(&mut self, emit: impl FnOnce(&mut Self) -> AdbResult<u32>) -> AdbResult<u32> {
        let depth = self.depth;
        let child = emit(self);
        self.depth = depth;

        child
    }

    /// Emits an owned [`Value`] subtree, returning the offset of its root: the whole of a dynamic value, or a part.
    pub(crate) fn value(&mut self, value: &Value) -> AdbResult<u32> {
        match value {
            Value::Leaf(scalar) => self.leaf(scalar),
            Value::List(items) => {
                self.begin()?;

                let mut children = Vec::with_capacity(items.len());
                for item in items {
                    children.push(self.value(item)?);
                }

                Ok(self.list(&children))
            }
            Value::Node(map) => {
                self.begin()?;

                // A `BTreeMap` iterates name-sorted, exactly what `object` requires.
                let mut entries: Vec<(&str, u32)> = Vec::with_capacity(map.len());
                for (name, child) in map {
                    let child_off = self.value(child)?;
                    entries.push((name.as_str(), child_off));
                }

                Ok(self.object(&entries))
            }
        }
    }

    /// The current write position as a `u32` offset (values stay far below 4 GiB).
    fn offset(&self) -> u32 {
        debug_assert!(
            self.buf.len() <= u32::MAX as usize,
            "value blob exceeds the 4 GiB offset space"
        );

        self.buf.len() as u32
    }
}

#[cfg(test)]
mod tests {
    use std::assert_matches;

    use super::*;
    use crate::{codec::decode, path::VPath};

    /// What `emit` writes, in `steps` lists, one in the other.
    fn below(
        steps: u32,
        enc: &mut NodeEncoder,
        emit: impl FnOnce(&mut NodeEncoder) -> AdbResult<u32>,
    ) -> AdbResult<u32> {
        for _ in 0..steps {
            enc.begin()?;
        }

        let innermost = emit(enc)?;

        Ok((0..steps).fold(innermost, |child, _| enc.list(&[child])))
    }

    /// `[{ age: 30, name: "Ann" }, { age: 31, name: "Bob" }, { name: "Cid", nickname: null }]`.
    fn people() -> Value {
        let text = |text: &str| Value::Leaf(Scalar::Str(String::from(text)));
        let object = |fields: [(&str, Value); 2]| Value::Node(fields.map(|(name, value)| (name.into(), value)).into());
        let age = |age| ("age", Value::Leaf(Scalar::U8(age)));

        Value::List(vec![
            object([age(30), ("name", text("Ann"))]),
            object([age(31), ("name", text("Bob"))]),
            object([("name", text("Cid")), ("nickname", Value::Leaf(Scalar::Null))]),
        ])
    }

    /// Asserts that `people` are written in `layout` as `parts`, one after the other.
    #[track_caller]
    fn assert_written(layout: Layout, parts: &[&[u8]]) {
        let blob = encode(&people(), layout, Depth::default()).unwrap();

        assert_eq!(
            blob.escape_ascii().to_string(),
            parts.concat().escape_ascii().to_string()
        );
    }

    #[test]
    fn a_value_of_version_1_is_written_as_arbordb_1_0_reads_it() {
        assert_written(
            Layout::V1,
            &[
                // The version, then the offset of the root.
                b"\x01\0\0\0\x99",
                // The first object, at 24, past its two leaves, at 5 and 8, and the text of its names, at 17.
                // Of each field, it holds the offset and the length of the name, then the offset of the vnode.
                b"\0\x07\x1E",
                b"\0\x0E\0\0\0\x03Ann",
                b"agename",
                b"\x02\0\0\0\x02",
                b"\0\0\0\x11\0\0\0\x03\0\0\0\x05",
                b"\0\0\0\x14\0\0\0\x04\0\0\0\x08",
                // The second one, at 72, which has the same names again.
                b"\0\x07\x1F",
                b"\0\x0E\0\0\0\x03Bob",
                b"agename",
                b"\x02\0\0\0\x02",
                b"\0\0\0\x41\0\0\0\x03\0\0\0\x35",
                b"\0\0\0\x44\0\0\0\x04\0\0\0\x38",
                // The third one, at 124.
                b"\0\x0E\0\0\0\x03Cid",
                b"\0\0",
                b"namenickname",
                b"\x02\0\0\0\x02",
                b"\0\0\0\x70\0\0\0\x04\0\0\0\x65",
                b"\0\0\0\x74\0\0\0\x08\0\0\0\x6E",
                // The list, at 153: the offset of each of its three elements.
                b"\x01\0\0\0\x03",
                b"\0\0\0\x18\0\0\0\x48\0\0\0\x7C",
            ],
        );
    }

    #[test]
    fn a_value_of_version_2_is_written_as_the_databases_hold_it() {
        assert_written(
            Layout::V2,
            &[
                // The version, then the offset of the root.
                b"\x02\0\0\0\x42",
                // The two leaves of the first object, at 5 and 7: the tag of a scalar, with the bit of a leaf,
                // and one byte for the length of a text.
                b"\x87\x1E",
                b"\xA4\x03Ann",
                // Its list of fields, at 12: how many bytes its numbers take, and how many names it has,
                // then the print of each, where each of them ends, and their text.
                b"\0\x02\xCA\x2C\x03\x07agename",
                // The object, at 25: where its list stands, and how far before it each of its leaves does.
                b"\x20\x0C\x14\x12",
                // The second one, at 36, which has the same list.
                b"\x87\x1F",
                b"\xA4\x03Bob",
                b"\x20\x0C\x07\x05",
                // The third one, at 62, past its two leaves, at 40 and 45, the name that the value lacks, at 46,
                // and its list, at 54, which borrows its names: the print of each, its length, and where it stands.
                b"\xA4\x03Cid",
                b"\x80",
                b"nickname",
                b"\x04\x02\x2C\x12\x04\x08\x15\x2E",
                b"\x20\x36\x16\x11",
                // The list, at 66: how far before it each of its three elements stands.
                b"\x10\x03\x29\x1E\x04",
            ],
        );
    }

    #[test]
    fn a_vnode_is_written_as_deep_as_the_database_takes_a_value_and_no_deeper() {
        let vnodes: [fn(&mut NodeEncoder) -> AdbResult<u32>; 4] = [
            |enc| enc.leaf(&Scalar::Null),
            |enc| enc.text("deep"),
            |enc| enc.bytes(b"deep"),
            |enc| {
                enc.begin()?;

                Ok(enc.object(&[]))
            },
        ];

        for (vnode, max) in vnodes
            .into_iter()
            .flat_map(|vnode| [0, 1, 128, 200].map(|max| (vnode, max)))
        {
            for layout in Layout::ALL {
                let depth = Depth::root(max);
                let blob = NodeEncoder::blob(layout, depth, |enc| below(max, enc, vnode)).unwrap();
                assert!(decode(&blob, depth).is_ok());

                let refused = NodeEncoder::blob(layout, depth, |enc| below(max + 1, enc, vnode));
                assert_matches!(refused, Err(AdbError::TooDeep { max_depth }) if max_depth == max);

                // A part of a value stands where the containers around it have led.
                let refused = NodeEncoder::blob(layout, depth.below(1), |enc| below(max, enc, vnode));
                assert_matches!(refused, Err(AdbError::TooDeep { max_depth }) if max_depth == max);
            }
        }
    }

    #[test]
    fn a_value_is_refused_for_the_path_from_its_root_to_the_first_vnode_that_is() {
        let twice = |at: &str| AdbError::NodeWrittenTwice(VPath::parse(at).unwrap());
        let path = VPath::parse("b[1]")
            .unwrap()
            .child_key("..")
            .child_name("x")
            .child_index(1);

        for layout in Layout::ALL {
            // { a: [null], b: [null, { "..": refused }, null], c: refused }
            let refused = NodeEncoder::blob(layout, Depth::default(), |enc| {
                enc.begin()?;
                let before = below(1, enc, |enc| enc.leaf(&Scalar::Null))?;

                enc.begin()?;
                let first = enc.leaf(&Scalar::Null)?;
                enc.begin()?;
                let vnode = enc.refuse(twice("x[1]"));
                let holder = enc.object(&[("..", vnode)]);
                let last = enc.leaf(&Scalar::Null)?;
                let list = enc.list(&[first, holder, last]);

                let after = enc.refuse(twice("y"));

                Ok(enc.object(&[("a", before), ("b", list), ("c", after)]))
            });
            assert_matches!(refused, Err(AdbError::NodeWrittenTwice(at)) if at == path, "{layout:?}");

            // The root itself.
            let refused = NodeEncoder::blob(layout, Depth::default(), |enc| Ok(enc.refuse(twice("x"))));
            assert_matches!(refused, Err(AdbError::NodeWrittenTwice(at)) if at.to_string() == "x", "{layout:?}");
        }
    }

    #[test]
    fn the_names_of_a_type_lead_to_the_first_vnode_that_is_refused_as_any_others_do() {
        for layout in Layout::ALL {
            let refused = NodeEncoder::blob(layout, Depth::default(), |enc| {
                enc.begin()?;
                let first = enc.leaf(&Scalar::Null)?;
                let second = enc.refuse(AdbError::NodeWrittenTwice(VPath::root()));

                Ok(enc.object_named(&["first", "second"], &[first, second]))
            });

            assert_matches!(
                refused,
                Err(AdbError::NodeWrittenTwice(at)) if at.to_string() == "second",
                "{layout:?}"
            );
        }
    }

    #[test]
    fn a_call_that_fails_ends_a_value_that_is_refused_already() {
        for layout in Layout::ALL {
            let refused = NodeEncoder::blob(layout, Depth::root(1), |enc| {
                enc.begin()?;
                enc.refuse(AdbError::NodeWrittenTwice(VPath::root()));

                below(1, enc, |enc| enc.leaf(&Scalar::Null))
            });

            assert_matches!(
                refused,
                Err(AdbError::TooDeep {
                    max_depth: 1,
                })
            );
        }
    }

    #[cfg(feature = "serde")]
    #[test]
    fn a_child_that_fails_ends_the_containers_that_it_began() {
        for layout in Layout::ALL {
            let blob = NodeEncoder::blob(layout, Depth::default(), |enc| {
                enc.begin()?;

                let failed = enc.child(|enc| below(2, enc, |_| Err(AdbError::Serde(String::from("no value")))));
                assert_matches!(failed, Err(AdbError::Serde(_)));

                // The one written in its place goes as deep as it would have without it.
                let child = enc.child(|enc| below(127, enc, |enc| enc.leaf(&Scalar::Null)))?;

                Ok(enc.list(&[child]))
            });

            assert!(decode(&blob.unwrap(), Depth::default()).is_ok());
        }
    }
}
