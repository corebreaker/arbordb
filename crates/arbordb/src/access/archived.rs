//! A [`Reader`] over a stored value blob, navigated zero-copy.
//!
//! Holds the file's whole entry — borrowed for one read, or shared by an accessor
//! that outlives its transaction — plus the offset at which the value payload begins
//! (just past the entry tag), and re-wraps that payload as an [`ArchivedValue`] per
//! call, reading a field straight out of the bytes without materializing the rest.

use super::{meter::Meter, unexpected::read_at, Reader};
use crate::{
    codec::{ArchivedNode, ArchivedValue, Depth},
    data::Scalar,
    error::{AdbError, AdbResult},
    vnode::NodeKind,
    path::VPath,
};

use std::ops::Deref;

/// A read cursor over one stored file's value blob, held in `B`: the transaction's
/// own entry bytes for a one-shot read, or a shared buffer for an accessor that
/// outlives the transaction.
pub(crate) struct ArchivedReader<B> {
    /// The file's whole entry blob.
    entry:  B,
    /// Where the value payload begins inside `entry` (just past the entry tag).
    offset: usize,
    /// The value's root-vnode offset, captured once at construction so each field
    /// read re-views the blob without re-validating its header.
    root:   u32,
    /// Where the root of the value stands, and how many steps below it a read goes at most.
    depth:  Depth,
    /// What the reads of the value have taken of its bytes.
    meter:  Meter,
}

impl<B: Deref<Target = [u8]>> ArchivedReader<B> {
    /// Wraps a file entry, reading its value payload starting at `offset` (past the
    /// entry tag), whose root stands at `depth`. The value header is validated **once** here; every later field
    /// read rebuilds the view from the captured root offset without re-checking it.
    pub(crate) fn new(entry: B, offset: usize, depth: Depth) -> AdbResult<Self> {
        let payload = entry
            .get(offset..)
            .ok_or_else(|| AdbError::Corrupt("truncated file entry".into()))?;

        let root = ArchivedValue::new(payload, depth)?.root_offset();

        Ok(Self {
            entry,
            offset,
            root,
            depth,
            meter: Meter::default(),
        })
    }

    /// The root vnode of the value payload, rebuilt from the root offset
    /// captured at construction (the header was validated there, so this skips it).
    fn root(&self) -> AdbResult<ArchivedNode<'_>> {
        let payload = self
            .entry
            .get(self.offset..)
            // no-coverage:start — `new` sliced this entry at this offset already
            .ok_or_else(|| AdbError::Corrupt("truncated file entry".into()))?;
        // no-coverage:stop

        Ok(ArchivedValue::with_root(payload, self.root, self.depth).root())
    }

    /// The root vnode of the value, for one more read of it ([`Meter::begin`]).
    #[inline]
    fn begin(&self) -> AdbResult<ArchivedNode<'_>> {
        let root = self.root()?;
        self.meter.begin(root)?;

        Ok(root)
    }

    /// The vnode at `at`, or `None` if nothing is there.
    #[inline]
    fn node(&self, at: &VPath) -> AdbResult<Option<ArchivedNode<'_>>> {
        self.begin()?.navigate(at)
    }
}

impl<B: Deref<Target = [u8]>> Reader for ArchivedReader<B> {
    fn scalar_at(&self, at: &VPath) -> AdbResult<Option<Scalar>> {
        match self.node(at)? {
            Some(node) => self.meter.scalar(node),
            None => Ok(None),
        }
    }

    fn kind_at(&self, at: &VPath) -> AdbResult<Option<NodeKind>> {
        match self.node(at)? {
            Some(node) => Ok(Some(node.kind()?)),
            None => Ok(None),
        }
    }

    fn len_at(&self, at: &VPath) -> AdbResult<usize> {
        read_at(self.begin()?, at, NodeKind::List, |node| node.len_if_list())
    }

    fn keys_at(&self, at: &VPath) -> AdbResult<Vec<String>> {
        let keys = read_at(self.begin()?, at, NodeKind::Object, |node| node.keys_if_object())?;

        Ok(self.meter.names(keys))
    }

    fn exists_at(&self, at: &VPath) -> AdbResult<bool> {
        Ok(self.node(at)?.is_some())
    }

    fn leaf_at(&self, at: &VPath) -> AdbResult<Scalar> {
        let leaf = read_at(self.begin()?, at, NodeKind::Leaf, |node| node.leaf())?;

        self.meter.decode(leaf)
    }

    fn max_depth(&self) -> u32 {
        self.depth.left()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{codec, value::Value};

    use std::{collections::BTreeMap, sync::Arc};

    fn vp(s: &str) -> VPath {
        VPath::parse(s).unwrap()
    }

    fn reader(value: &Value) -> ArchivedReader<Vec<u8>> {
        ArchivedReader::new(codec::encode(value, Depth::default()).unwrap(), 0, Depth::default()).unwrap()
    }

    #[test]
    fn archived_reader_navigates_a_stored_value() {
        let value = Value::Node(BTreeMap::from([
            (String::from("n"), Value::Leaf(Scalar::I64(5))),
            (
                String::from("xs"),
                Value::List(vec![Value::Leaf(Scalar::I64(1)), Value::Leaf(Scalar::I64(2))]),
            ),
        ]));

        let r = reader(&value);

        assert_eq!(r.scalar_at(&vp("n")).unwrap(), Some(Scalar::I64(5)));
        assert_eq!(r.kind_at(&vp("n")).unwrap(), Some(NodeKind::Leaf));
        assert_eq!(r.kind_at(&vp("xs")).unwrap(), Some(NodeKind::List));
        assert_eq!(r.kind_at(&VPath::root()).unwrap(), Some(NodeKind::Object));
        assert_eq!(r.leaf_at(&vp("n")).unwrap(), Scalar::I64(5));
        assert_eq!(r.len_at(&vp("xs")).unwrap(), 2);
        assert_eq!(
            r.keys_at(&VPath::root()).unwrap(),
            vec![String::from("n"), String::from("xs")]
        );
        assert!(r.exists_at(&vp("n")).unwrap());

        // A path that leads nowhere: scalar/kind report `None`, leaf/length/keys error.
        let missing = vp("nope");
        assert!(r.scalar_at(&missing).unwrap().is_none());
        assert!(r.kind_at(&missing).unwrap().is_none());
        assert!(!r.exists_at(&missing).unwrap());
        assert!(r.leaf_at(&missing).is_err());
        assert!(r.len_at(&missing).is_err());
        assert!(r.keys_at(&missing).is_err());

        // A truncated offset past the entry is rejected at construction.
        assert!(ArchivedReader::new(codec::encode(&value, Depth::default()).unwrap(), 9999, Depth::default()).is_err());
    }

    #[test]
    fn archived_reader_reads_borrowed_and_shared_bytes_alike() {
        let value = Value::Node(BTreeMap::from([(String::from("n"), Value::Leaf(Scalar::I64(5)))]));
        let entry = codec::encode(&value, Depth::default()).unwrap();

        let borrowed = ArchivedReader::new(entry.as_slice(), 0, Depth::default()).unwrap();
        let shared = ArchivedReader::new(Arc::<[u8]>::from(entry.as_slice()), 0, Depth::default()).unwrap();

        assert_eq!(borrowed.scalar_at(&vp("n")).unwrap(), Some(Scalar::I64(5)));
        assert_eq!(shared.scalar_at(&vp("n")).unwrap(), Some(Scalar::I64(5)));
    }
}
