//! [`NodeEncoder`] — the one writer of value blobs, laid out as [`archived`](super::archived) reads them.
//!
//! A blob is written from a [`Value`], from a typed value ([`AData::encode_node`](crate::data::AData::encode_node)),
//! or from one that Serde serializes. Whatever it comes from, each of its vnodes is written here,
//! the children of a container before it, and returns its offset, which the container records.
//!
//! A value nested deeper than the database takes one ([`Depth`]) is so refused here, wherever it comes from:
//! a store never writes what a read of the same database would refuse.

use super::{
    layout::{FORMAT_VERSION, HEADER_LEN, LEAF, LIST, NODE},
    put_u32,
    Depth,
};

use crate::{data::Scalar, error::AdbResult, value::Value};

/// Serialises `value`, whose root stands at `depth`, into a self-contained value blob.
pub(crate) fn encode(value: &Value, depth: Depth) -> AdbResult<Vec<u8>> {
    NodeEncoder::blob(depth, |enc| enc.value(value))
}

/// A sink that emits one value blob's vnodes children-first, driven by
/// [`AData::encode_node`](crate::data::AData::encode_node).
/// Public only so the `#[derive(AData)]` macro's generated
/// code can drive it from the user's crate; it is **not** part of the stable API.
#[doc(hidden)]
pub struct NodeEncoder {
    /// The blob being built.
    buf:   Vec<u8>,
    /// Where the next vnode stands: one step further down for each container that has begun and not ended yet.
    depth: Depth,
}

impl NodeEncoder {
    /// Builds a value blob: `emit` writes the vnodes of the value, its root last, and returns the offset of the root,
    /// which stands at `depth`.
    pub(crate) fn blob(depth: Depth, emit: impl FnOnce(&mut Self) -> AdbResult<u32>) -> AdbResult<Vec<u8>> {
        // The header holds the offset of the root, known only once the root is written.
        let mut buf = Vec::with_capacity(HEADER_LEN);
        buf.push(FORMAT_VERSION);
        put_u32(&mut buf, 0);

        let mut enc = Self {
            buf,
            depth,
        };

        let root = emit(&mut enc)?;
        enc.buf[1..HEADER_LEN].copy_from_slice(&root.to_be_bytes());

        Ok(enc.buf)
    }

    /// Where the next vnode stands.
    pub(crate) fn depth(&self) -> Depth {
        self.depth
    }

    /// Emits a leaf vnode holding `scalar`, returning its offset.
    /// Fails where it would stand deeper than the database takes a value.
    #[doc(hidden)]
    pub fn leaf(&mut self, scalar: &Scalar) -> AdbResult<u32> {
        self.depth.check()?;

        let off = self.offset();
        self.buf.push(LEAF);
        scalar.encode(&mut self.buf);

        Ok(off)
    }

    /// Begins a list or an object, before any of its children is emitted:
    /// each stands one step below it, until [`list`](Self::list) or [`object`](Self::object) ends it.
    /// Fails where it would stand deeper than the database takes a value.
    #[doc(hidden)]
    pub fn begin(&mut self) -> AdbResult<()> {
        self.depth.check()?;
        self.depth = self.depth.below(1);

        Ok(())
    }

    /// Ends, as a list, the container that [`begin`](Self::begin) began last:
    /// emits its vnode over `children` (their already-emitted offsets, in order), returning its offset.
    #[doc(hidden)]
    pub fn list(&mut self, children: &[u32]) -> u32 {
        self.depth = self.depth.above();

        let off = self.offset();
        self.buf.push(LIST);
        put_u32(&mut self.buf, children.len() as u32);
        for child in children {
            put_u32(&mut self.buf, *child);
        }

        off
    }

    /// Ends, as an object, the container that [`begin`](Self::begin) began last:
    /// emits its vnode over `entries` — `(field name, already-emitted child offset)` pairs that MUST be name-sorted
    /// and unique, since lookups binary-search the table —, returning its offset.
    /// The bytes of the names come first, then the vnode.
    #[doc(hidden)]
    pub fn object(&mut self, entries: &[(&str, u32)]) -> u32 {
        self.depth = self.depth.above();

        let mut records: Vec<(u32, u32, u32)> = Vec::with_capacity(entries.len());
        for (name, child_off) in entries {
            let name_off = self.offset();
            self.buf.extend_from_slice(name.as_bytes());
            records.push((name_off, name.len() as u32, *child_off));
        }

        let off = self.offset();
        self.buf.push(NODE);
        put_u32(&mut self.buf, records.len() as u32);
        for (name_off, name_len, child_off) in records {
            put_u32(&mut self.buf, name_off);
            put_u32(&mut self.buf, name_len);
            put_u32(&mut self.buf, child_off);
        }

        off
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

    /// Emits an owned [`Value`] subtree, returning the offset of its root: the whole of a dynamic value,
    /// and the fallback the default [`AData::encode_node`](crate::data::AData::encode_node) takes
    /// for a type that has no direct override.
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
    use super::*;
    use crate::{codec::decode, error::AdbError};

    use std::assert_matches;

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

    #[test]
    fn a_vnode_is_written_as_deep_as_the_database_takes_a_value_and_no_deeper() {
        let vnodes: [fn(&mut NodeEncoder) -> AdbResult<u32>; 2] = [
            |enc| enc.leaf(&Scalar::Null),
            |enc| {
                enc.begin()?;

                Ok(enc.object(&[]))
            },
        ];

        for (vnode, max) in vnodes
            .into_iter()
            .flat_map(|vnode| [0, 1, 128, 200].map(|max| (vnode, max)))
        {
            let depth = Depth::root(max);
            let blob = NodeEncoder::blob(depth, |enc| below(max, enc, vnode)).unwrap();
            assert!(decode(&blob, depth).is_ok());

            let refused = NodeEncoder::blob(depth, |enc| below(max + 1, enc, vnode));
            assert_matches!(refused, Err(AdbError::TooDeep { max_depth }) if max_depth == max);

            // A part of a value stands where the containers around it have led.
            let refused = NodeEncoder::blob(depth.below(1), |enc| below(max, enc, vnode));
            assert_matches!(refused, Err(AdbError::TooDeep { max_depth }) if max_depth == max);
        }
    }

    #[cfg(feature = "serde")]
    #[test]
    fn a_child_that_fails_ends_the_containers_that_it_began() {
        let blob = NodeEncoder::blob(Depth::default(), |enc| {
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
