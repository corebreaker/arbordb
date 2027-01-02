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

use std::sync::atomic::{AtomicUsize, Ordering};

use crate::{
    codec::{ArchivedLeaf, ArchivedNode, Unread},
    data::Scalar,
    error::AdbResult,
    value::Value,
};

/// How many times the bytes of a value its reads take before the value is checked.
const TIMES: usize = 8;

/// How many bytes the reads of a value take, however small it is, before the value is checked.
const LEAST: usize = 1 << 16;

/// The bytes that the reads of a cursor have taken.
/// The count is atomic for the cursor to be `Sync`; two reads that raced for it would only lose the bytes of one.
#[derive(Default)]
pub(crate) struct Meter {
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

    /// The scalar of `leaf`, once its bytes are counted.
    #[inline]
    pub(super) fn decode(&self, mut leaf: ArchivedLeaf<'_>) -> AdbResult<Scalar> {
        let scalar = leaf.scalar();
        self.count(leaf.taken());

        scalar
    }

    /// The value of `node`, with all that it holds, once the bytes that it stands in are counted:
    /// a walk that reads each of them once.
    pub(super) fn value(&self, node: ArchivedNode<'_>) -> AdbResult<Value> {
        let unread = Unread::new(node.blob_len());
        let value = node.value(&unread);
        self.count(node.blob_len() - unread.left());

        value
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
    use std::{assert_matches, fmt::Debug};

    use super::*;
    use crate::{
        codec::{ArchivedValue, Depth, Layout, NodeEncoder},
        error::AdbError,
        path::VPath,
    };

    /// The bytes of a list of `len` elements, each offset of which leads to the same text of a thousand bytes.
    fn list(len: usize) -> Vec<u8> {
        NodeEncoder::blob(Layout::NEWEST, Depth::default(), |enc| {
            enc.begin()?;
            let text = enc.leaf(&Scalar::Str("x".repeat(1_000)))?;

            Ok(enc.list(&vec![text; len]))
        })
        .unwrap()
        .to_vec()
    }

    /// How many reads of the vnode at `at` in `blob` pass, of `times` of them, each made by `read`.
    fn passed_by<T: Debug>(
        read: impl Fn(&Meter, ArchivedNode<'_>) -> AdbResult<T>,
        blob: &[u8],
        at: &VPath,
        times: usize,
    ) -> usize {
        let root = ArchivedValue::new(blob, Depth::default()).unwrap().root();
        let meter = Meter::default();

        let reads = (0..times).map(|_| {
            meter.begin(root)?;

            read(&meter, root.navigate(at)?.unwrap())
        });

        reads
            .inspect(|read| assert_matches!(read, Ok(_) | Err(AdbError::Corrupt(_))))
            .filter(AdbResult::is_ok)
            .count()
    }

    /// How many reads of the first element of `blob`, a text, pass, of `times` of them.
    fn passed(blob: &[u8], times: usize) -> usize {
        passed_by(Meter::scalar, blob, &VPath::root().child_index(0), times)
    }

    #[test]
    fn a_sound_value_is_read_any_number_of_times() {
        assert_eq!(passed(&list(1), 1_000), 1_000);

        // So is one that goes deeper than the database takes a value: beside the text, two hundred lists,
        // one in the other.
        let deep = NodeEncoder::blob(Layout::NEWEST, Depth::unlimited(), |enc| {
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
    fn a_vnode_read_whole_counts_for_the_bytes_of_all_that_it_holds() {
        let first = VPath::root().child_index(0);
        let whole = |blob: &[u8], at: &VPath, times| passed_by(Meter::value, blob, at, times);

        // As many reads pass as of the same text by its scalar.
        assert_eq!(whole(&list(1), &first, 1_000), 1_000);
        assert_eq!(whole(&list(3), &first, 1_000), passed(&list(3), 1_000));

        // A list of a hundred bytes or so, in a corrupted value: each read takes the bytes of its elements too.
        // For each of them, the byte of its kind, that of its type, eight for the number, and four for its offset,
        // beside five for the list; or, in version 2, one byte for its kind and its type, and one for where it stands,
        // beside one for the list. One byte more counts for the read itself.
        for (layout, taken) in [
            (Layout::V1, 10 * (1 + 1 + 8 + 4) + 5 + 1),
            (Layout::V2, 10 * (1 + 8 + 1) + 1 + 1),
        ] {
            let numbers = NodeEncoder::blob(layout, Depth::default(), |enc| {
                enc.begin()?;
                enc.begin()?;
                let numbers: Vec<_> = (0..10).map(|n| enc.leaf(&Scalar::I64(n)).unwrap()).collect();
                let numbers = enc.list(&numbers);

                Ok(enc.list(&[numbers; 100]))
            });

            assert_eq!(
                whole(&numbers.unwrap(), &first, 10_000),
                LEAST / taken + 1,
                "{layout:?}"
            );
        }

        // One that is refused counts as well, for what it took: all the bytes, where they would be read twice.
        let twice = list(100);
        let root = ArchivedValue::new(&twice, Depth::default()).unwrap().root();
        let meter = Meter::default();
        assert_matches!(meter.value(root), Err(AdbError::Corrupt(_)));
        assert!(meter.read.load(Ordering::Relaxed) > 1_000);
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
