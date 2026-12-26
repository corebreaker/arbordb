//! [`Meter`] — what keeps the reads of a stored value in proportion to the bytes that hold it.
//!
//! A `load` goes down a value through the reads of a cursor, each at the path of a vnode,
//! which tell nothing of the walk that they belong to.
//! In a sound value, each path leads to a vnode of its own,
//! so that the reads of a `load` take, all together, about the bytes of the value.
//! In a corrupted one, several offsets may lead to one vnode, which so stands at as many paths:
//! ten lists, each of which holds the next one ten times over, make ten billion of them out of a few hundred bytes.
//!
//! So a cursor counts the bytes that its reads take. Once they add up to several times those of the value,
//! as they do through an accessor that reads one field over and over, or where an untagged enum tries its variants,
//! it walks over the whole value ([`ArchivedNode::check`]). A sound one passes, and the count begins again:
//! the walk costs a fraction of the reads before it. Any other fails the read, and the `load` with it.

use crate::{
    codec::{ArchivedNode, Reader},
    data::Scalar,
    error::AdbResult,
};

use std::sync::atomic::{AtomicUsize, Ordering};

/// How many times the bytes of a value its reads take before the value is checked.
const TIMES: usize = 8;

/// How many bytes the reads of a value take, however small it is, before the value is checked.
const LEAST: usize = 1 << 16;

/// The bytes that the reads of a cursor have taken.
/// The count is atomic for the cursor to be `Sync`; two reads that raced for it would only lose the bytes of one.
#[derive(Default)]
pub(super) struct Meter {
    /// The bytes read since the value was last checked.
    read: AtomicUsize,
}

impl Meter {
    /// Lets one more read of the value whose root vnode is `root` begin, and counts it for one byte,
    /// or fails where the reads before it took many times the bytes of the value, which turns out to be corrupted.
    #[inline]
    pub(super) fn begin(&self, root: ArchivedNode<'_>) -> AdbResult<()> {
        if self.read.load(Ordering::Relaxed) > root.blob_len().saturating_mul(TIMES).max(LEAST) {
            self.check(root)?;
        }

        self.count(1);

        Ok(())
    }

    /// Checks the value whose root vnode is `root`, and begins the count again.
    #[cold]
    fn check(&self, root: ArchivedNode<'_>) -> AdbResult<()> {
        root.check()?;
        self.read.store(0, Ordering::Relaxed);

        Ok(())
    }

    /// The scalar of `node`, if it is a leaf, once its bytes are counted.
    #[inline]
    pub(super) fn scalar(&self, node: ArchivedNode<'_>) -> AdbResult<Option<Scalar>> {
        match node.leaf()? {
            Some(leaf) => self.decode(leaf).map(Some),
            None => Ok(None),
        }
    }

    /// The scalar that `leaf`, the reader of a leaf, stands before, once its bytes are counted.
    #[inline]
    pub(super) fn decode(&self, mut leaf: Reader<'_>) -> AdbResult<Scalar> {
        let scalar = Scalar::decode(&mut leaf);
        self.count(leaf.position());

        scalar
    }

    /// Counts the bytes of the names that a read returned, and hands them back.
    pub(super) fn names(&self, names: Vec<String>) -> Vec<String> {
        self.count(names.iter().map(|name| name.len() + 1).sum());

        names
    }

    /// Counts `bytes` bytes more.
    #[inline]
    fn count(&self, bytes: usize) {
        let read = self.read.load(Ordering::Relaxed);
        self.read.store(read.saturating_add(bytes), Ordering::Relaxed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        codec::{ArchivedValue, Depth, NodeEncoder},
        error::AdbError,
        path::VPath,
    };

    use std::assert_matches;

    /// The bytes of a list of `len` elements, each offset of which leads to the same text of a thousand bytes.
    fn list(len: usize) -> Vec<u8> {
        NodeEncoder::blob(Depth::default(), |enc| {
            enc.begin()?;
            let text = enc.leaf(&Scalar::Str("x".repeat(1_000)))?;

            Ok(enc.list(&vec![text; len]))
        })
        .unwrap()
    }

    /// How many reads of the first element of `blob` pass, of `times` of them.
    fn passed(blob: &[u8], times: usize) -> usize {
        let root = ArchivedValue::new(blob, Depth::default()).unwrap().root();
        let meter = Meter::default();
        let first = VPath::root().child_index(0);

        let reads = (0..times).map(|_| {
            meter.begin(root)?;

            meter.scalar(root.navigate(&first)?.unwrap())
        });

        reads
            .inspect(|read| assert_matches!(read, Ok(_) | Err(AdbError::Corrupt(_))))
            .filter(AdbResult::is_ok)
            .count()
    }

    #[test]
    fn a_sound_value_is_read_any_number_of_times() {
        assert_eq!(passed(&list(1), 1_000), 1_000);

        // So is one that goes deeper than the database takes a value: beside the text, two hundred lists,
        // one in the other.
        let deep = NodeEncoder::blob(Depth::unlimited(), |enc| {
            enc.begin()?;
            let text = enc.leaf(&Scalar::Str("x".repeat(1_000)))?;

            for _ in 0..200 {
                enc.begin()?;
            }

            let lists = (0..200).fold(text, |child, _| enc.list(&[child]));

            Ok(enc.list(&[text, lists]))
        });

        assert_eq!(passed(&deep.unwrap(), 1_000), 1_000);
    }

    #[test]
    fn a_corrupted_value_fails_each_read_once_they_took_many_times_its_bytes() {
        // Each read takes 1,006 bytes: the reads of a small value take 64 KiB before it is checked,
        // and those of a larger one eight times its bytes.
        assert_eq!(passed(&list(3), 1_000), LEAST / 1_006 + 1);
        assert_eq!(passed(&list(10_000), 1_000), TIMES * list(10_000).len() / 1_006 + 1);
    }

    #[test]
    fn the_names_of_an_object_count_for_their_bytes() {
        let blob = list(3);
        let root = ArchivedValue::new(&blob, Depth::default()).unwrap().root();
        let meter = Meter::default();
        meter.begin(root).unwrap();

        let names = vec!["x".repeat(LEAST)];
        assert_eq!(meter.names(names.clone()), names);
        assert_matches!(meter.begin(root), Err(AdbError::Corrupt(_)));
    }
}
