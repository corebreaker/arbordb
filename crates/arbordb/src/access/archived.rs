//! A [`Reader`] over a stored value blob, navigated zero-copy.
//!
//! Holds the file's whole entry — borrowed for one read, or shared by an accessor
//! that outlives its transaction — plus the offset at which the value payload begins
//! (just past the head of the entry), and re-wraps that payload as an [`ArchivedValue`] per
//! call, reading a field straight out of the bytes without materializing the rest.

use std::ops::Deref;

use super::{meter::Meter, InPlace, Reader};
use crate::{
    codec::{ArchivedNode, ArchivedValue, Depth},
    data::Scalar,
    error::{AdbError, AdbResult},
    vnode::NodeKind,
    path::{TreeIds, VPath},
    value::Value,
};

/// A read cursor over one stored file's value blob, held in `B`: the transaction's
/// own entry bytes for a one-shot read, or a shared buffer for an accessor that
/// outlives the transaction.
pub(crate) struct ArchivedReader<B> {
    /// The file's whole entry blob.
    entry:  B,
    /// Where the value payload begins inside `entry` (just past its head).
    offset: usize,
    /// The value's root-vnode offset, captured once at construction so each field
    /// read re-views the blob without re-validating its header.
    root:   u32,
    /// Where the root of the value stands, and how many steps below it a read goes at most.
    depth:  Depth,
    /// What the reads of the value have taken of its bytes.
    meter:  Meter,
    /// What the paths remember the vnodes of the value by.
    ids:    TreeIds,
}

impl<B: Deref<Target = [u8]>> ArchivedReader<B> {
    /// Wraps a file entry, reading its value payload starting at `offset` (past the
    /// head of the entry), whose root stands at `depth`. The value header is validated **once** here; every later field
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
            ids: TreeIds::default(),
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

    /// Begins one more read of the value.
    #[inline]
    fn begin(&self) -> AdbResult<InPlace<'_>> {
        // The value never changes: it has one state.
        InPlace::begin(self.root()?, &self.meter, self.ids.in_state(0))
    }
}

impl<B: Deref<Target = [u8]>> Reader for ArchivedReader<B> {
    fn scalar_at(&self, at: &VPath) -> AdbResult<Option<Scalar>> {
        self.begin()?.scalar_at(at)
    }

    fn kind_at(&self, at: &VPath) -> AdbResult<Option<NodeKind>> {
        self.begin()?.kind_at(at)
    }

    fn len_at(&self, at: &VPath) -> AdbResult<usize> {
        self.begin()?.len_at(at)
    }

    fn keys_at(&self, at: &VPath) -> AdbResult<Vec<String>> {
        self.begin()?.keys_at(at)
    }

    fn exists_at(&self, at: &VPath) -> AdbResult<bool> {
        self.begin()?.exists_at(at)
    }

    fn leaf_at(&self, at: &VPath) -> AdbResult<Scalar> {
        self.begin()?.leaf_at(at)
    }

    fn value_at(&self, at: &VPath) -> AdbResult<Value> {
        self.begin()?.value_at(at)
    }

    fn max_depth(&self) -> u32 {
        self.depth.left()
    }
}

#[cfg(test)]
mod tests {
    use std::{collections::BTreeMap, sync::Arc};

    use super::*;
    use crate::{
        access::edits::{assert_remembers, far_down},
        codec::{self, Layout},
    };

    fn vp(s: &str) -> VPath {
        VPath::parse(s).unwrap()
    }

    /// The bytes that store `value`.
    fn entry(value: &Value) -> Vec<u8> {
        codec::encode(value, Layout::NEWEST, Depth::default()).unwrap().to_vec()
    }

    fn reader(value: &Value) -> ArchivedReader<Vec<u8>> {
        ArchivedReader::new(entry(value), 0, Depth::default()).unwrap()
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
        assert!(ArchivedReader::new(entry(&value), 9999, Depth::default()).is_err());
    }

    #[test]
    fn each_read_has_the_paths_remember_where_the_vnodes_stand() {
        assert_remembers(&reader(&far_down()));
    }

    #[test]
    fn archived_reader_reads_borrowed_and_shared_bytes_alike() {
        let value = Value::Node(BTreeMap::from([(String::from("n"), Value::Leaf(Scalar::I64(5)))]));
        let entry = entry(&value);

        let borrowed = ArchivedReader::new(entry.as_slice(), 0, Depth::default()).unwrap();
        let shared = ArchivedReader::new(Arc::<[u8]>::from(entry.as_slice()), 0, Depth::default()).unwrap();

        assert_eq!(borrowed.scalar_at(&vp("n")).unwrap(), Some(Scalar::I64(5)));
        assert_eq!(shared.scalar_at(&vp("n")).unwrap(), Some(Scalar::I64(5)));
    }
}
