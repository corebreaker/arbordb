//! What a read answers where the vnode that it needs is not there, or is of another kind.
//!
//! The readers answer alike, and each type that loads from a vnode of a given kind passes their answer on.
//!
//! [`AdbError::UnexpectedNode`] names a vnode of another kind, as a write there would
//! ([`Value::try_set_value`](crate::Value::try_set_value)):
//! the one at the path of the read, or, where nothing stands there, the one on the way that holds no such child.
//! So a struct read where a leaf stands tells of the leaf, rather than of a field that it misses.
//! [`AdbError::PathNotFound`] is left to a path where nothing stands, though a vnode could:
//! that of a field which an object lacks, or of an element past the end of a list.
//! [`AdbError::Corrupt`] is left to the bytes that cannot be decoded, whatever the type that they are read as.
//!
//! A read looks for the kind of what it found only once it failed: one that passes pays nothing for the answer.

use super::Reader;
use crate::{
    codec::ArchivedNode,
    error::{AdbError, AdbResult},
    path::VPath,
    vnode::NodeKind,
};

/// What `read` takes of the vnode at `at` below `root`, which must be of the kind `needed`:
/// `read` answers `None` for a vnode of any other, and the read then fails, as it does where nothing stands.
///
/// It goes down the value once, whatever it answers: an untagged enum fails so for each variant that it gives up.
/// It is inlined into each read of a scalar, and into each count of a list, which a call would slow by a tenth.
#[inline(always)]
pub(super) fn read_at<'a, T>(
    root: ArchivedNode<'a>,
    at: &VPath,
    needed: NodeKind,
    read: impl FnOnce(ArchivedNode<'a>) -> AdbResult<Option<T>>,
) -> AdbResult<T> {
    let (node, steps) = root.follow(at)?;

    if steps == at.len()
        && let Some(answer) = read(node)?
    {
        return Ok(answer);
    }

    Err(refused(at, steps, node, needed))
}

/// The error of a read that needs, at `at`, a vnode of the kind `needed`,
/// where `at` leads `steps` steps down the value, to `last`, and no further.
///
/// It takes the vnode itself: a reference to it would have each read that passes write the vnode to the stack.
#[cold]
fn refused(at: &VPath, steps: usize, last: ArchivedNode<'_>, needed: NodeKind) -> AdbError {
    match last.kind() {
        Ok(found) => stopped(at, steps, found, needed.as_str()),
        Err(error) => error,
    }
}

/// The error of a read through `reader` that needs, at `at`, a vnode of the kind that `expected` names, and found none:
/// it looks for the vnode at `at`, then for the last one on the way there.
#[cold]
pub(crate) fn unexpected<R: Reader + ?Sized>(reader: &R, at: &VPath, expected: &'static str) -> AdbError {
    let last = (0..=at.len()).rev().find_map(|steps| {
        let found = reader.kind_at(&at.prefix(steps)).transpose()?;

        Some((steps, found))
    });

    match last {
        Some((steps, Ok(found))) => stopped(at, steps, found, expected),
        Some((_, Err(error))) => error,
        // A reader of the caller's own that holds nothing, not even a root.
        None => AdbError::PathNotFound(at.clone()),
    }
}

/// The error of a read that needs, at `at`, a vnode of the kind that `expected` names,
/// where `at` leads `steps` steps down the value, to a vnode of the kind `found`, and no further.
#[cold]
fn stopped(at: &VPath, steps: usize, found: NodeKind, expected: &'static str) -> AdbError {
    let expected = match at.segments().get(steps) {
        // A container of the kind that holds such a child, but not this one.
        Some(step) if NodeKind::container_of(step) == found => return AdbError::PathNotFound(at.clone()),
        Some(step) => NodeKind::container_of(step).as_str(),
        None => expected,
    };

    AdbError::UnexpectedNode {
        path: at.prefix(steps),
        expected,
        found: found.as_str(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        access::{ArchivedReader, MemWriter, Writer},
        codec::{self, Depth},
        data::Scalar,
    };

    use std::{array, assert_matches, fmt::Debug, mem};

    /// A reader of a caller's own, which answers what the one that it holds does, but for `leaf_at`,
    /// whose default it keeps, and which holds nothing without one.
    struct Own<'a>(Option<&'a dyn Reader>);

    impl Reader for Own<'_> {
        fn scalar_at(&self, at: &VPath) -> AdbResult<Option<Scalar>> {
            self.0.map_or(Ok(None), |reader| reader.scalar_at(at))
        }

        fn kind_at(&self, at: &VPath) -> AdbResult<Option<NodeKind>> {
            self.0.map_or(Ok(None), |reader| reader.kind_at(at))
        }

        fn len_at(&self, at: &VPath) -> AdbResult<usize> {
            match self.0 {
                Some(reader) => reader.len_at(at),
                None => Err(unexpected(self, at, NodeKind::List.as_str())),
            }
        }

        fn keys_at(&self, at: &VPath) -> AdbResult<Vec<String>> {
            match self.0 {
                Some(reader) => reader.keys_at(at),
                None => Err(unexpected(self, at, NodeKind::Object.as_str())),
            }
        }

        fn exists_at(&self, at: &VPath) -> AdbResult<bool> {
            Ok(self.kind_at(at)?.is_some())
        }
    }

    /// `{ n: 5, xs: [1, { k: true }] }`, built through a writer.
    fn sample() -> MemWriter {
        let writer = MemWriter::new(Depth::default());
        let xs = VPath::root().child_name("xs");
        writer
            .put_scalar(&VPath::root().child_name("n"), Scalar::I64(5))
            .unwrap();
        writer.ensure_container(&xs, true).unwrap();
        writer.put_scalar(&xs.child_index(0), Scalar::I64(1)).unwrap();
        writer
            .put_scalar(&xs.child_index(1).child_name("k"), Scalar::Bool(true))
            .unwrap();

        writer
    }

    /// What `answer` tells, by its message where it is an error.
    fn told<T: Debug>(answer: AdbResult<T>) -> String {
        answer.map_or_else(|error| error.to_string(), |value| format!("{value:?}"))
    }

    /// The answers of the reads through `reader` that need a vnode of a given kind at `at`:
    /// those of a leaf, of a list and of an object.
    fn answers(reader: &dyn Reader, at: &VPath) -> [String; 3] {
        [
            told(reader.leaf_at(at)),
            told(reader.len_at(at)),
            told(reader.keys_at(at)),
        ]
    }

    #[test]
    fn each_reader_tells_the_vnode_that_stands_where_a_read_needs_one_of_another_kind() {
        let built = sample();
        let blob = codec::encode(&sample().into_value(), Depth::default()).unwrap();
        let stored = ArchivedReader::new(blob, 0, Depth::default()).unwrap();
        let own = Own(Some(&stored));

        // A vnode of another kind at the path itself, or on the way there, whatever the read needs at the path.
        let unexpected = |path: &str, expected: &str, found: &str| {
            format!("unexpected vnode at '{path}': expected {expected}, found {found}")
        };
        let through = |path, expected, found| array::from_fn(|_| unexpected(path, expected, found));

        // Nothing there, where a vnode could stand: a field that an object lacks, or an element past the end of a list.
        let missing = |path| array::from_fn(|_| format!("path not found: {path}"));

        // The path of a read, then what it answers where it needs a leaf, a list and an object there.
        let cases: [(&str, [String; 3]); 12] = [
            (
                "n",
                [
                    String::from("I64(5)"),
                    unexpected("n", "list", "leaf"),
                    unexpected("n", "object", "leaf"),
                ],
            ),
            (
                "xs",
                [
                    unexpected("xs", "leaf", "list"),
                    String::from("2"),
                    unexpected("xs", "object", "list"),
                ],
            ),
            (
                "",
                [
                    unexpected("", "leaf", "object"),
                    unexpected("", "list", "object"),
                    String::from(r#"["n", "xs"]"#),
                ],
            ),
            ("n/x", through("n", "object", "leaf")),
            ("n[0]/x[1]", through("n", "list", "leaf")),
            ("xs/k", through("xs", "object", "list")),
            ("xs[1][0]", through("xs[1]", "list", "object")),
            ("[0]", through("", "list", "object")),
            ("m", missing("m")),
            ("m/x[0]", missing("m/x[0]")),
            ("xs[2]", missing("xs[2]")),
            ("xs[1]/j", missing("xs[1]/j")),
        ];

        for (path, expected) in cases {
            let at = VPath::parse(path).unwrap();
            assert_eq!(answers(&stored, &at), expected, "in a stored value, at '{path}'");
            assert_eq!(answers(&built, &at), expected, "in a value being built, at '{path}'");

            // A reader of the caller's own gets the answer for a leaf from the kinds that it tells.
            assert_eq!(answers(&own, &at), expected, "through a reader of its own, at '{path}'");
        }
    }

    #[test]
    fn a_read_that_finds_a_vnode_which_cannot_be_decoded_tells_so() {
        let at = VPath::root().child_name("n");
        let mut blob = codec::encode(&sample().into_value(), Depth::default()).unwrap();

        // The leaf at `n` comes first, past the 5 bytes of the header:
        // its first byte, 0, takes a value that tells no kind.
        assert_eq!(mem::replace(&mut blob[5], 9), 0);
        let damaged = ArchivedReader::new(blob, 0, Depth::default()).unwrap();

        for reader in [&damaged as &dyn Reader, &Own(Some(&damaged))] {
            for path in [&at, &at.child_name("x"), &at.child_index(0)] {
                assert_matches!(reader.leaf_at(path), Err(AdbError::Corrupt(_)), "at '{path}'");
            }
        }

        assert_matches!(damaged.len_at(&at), Err(AdbError::Corrupt(_)));
        assert_matches!(damaged.keys_at(&at), Err(AdbError::Corrupt(_)));
    }

    #[test]
    fn a_reader_of_the_callers_own_that_holds_nothing_has_no_vnode_to_tell_of() {
        let nothing = Own(None);

        for path in ["", "n", "xs[0]/k"] {
            let at = VPath::parse(path).unwrap();
            let missing: [String; 3] = array::from_fn(|_| format!("path not found: {path}"));

            assert_eq!(answers(&nothing, &at), missing);
            assert!(!nothing.exists_at(&at).unwrap(), "at '{path}'");
        }
    }
}
