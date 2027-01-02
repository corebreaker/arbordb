//! What a type stored as a list asks of that list, where the type knows how many elements it has:
//! a tuple, an array, a positional struct (`#[arbor(positional)]`), and a tuple variant of an enum.
//!
//! The elements of a list have no name. A struct stored as an object ignores the fields that it does not know,
//! each of which tells what it is; nothing tells what an element past the last one of the type is.
//! It would be lost with no error, and an untagged enum would take the value of one variant for another,
//! which stores more elements. So a type loads from a list that holds no more elements than it has ([`elements_at`]).
//!
//! A list that holds fewer lacks the last ones. A tuple and an array need them all ([`elements_of`]).
//! A positional struct and a tuple variant load each one that is missing as a struct loads a missing field:
//! by its `default`, or as `None`, or by an error. An application may so add a field at the end of a positional struct,
//! and read the values that it stored before.
//!
//! A `store` that finds a longer list in its place clears it first ([`list_for`]), as that of a `Vec` does:
//! what it stores would otherwise be a list that it does not load.

use super::clear::clear_container;

use crate::{
    access::{unexpected, Reader, Writer},
    error::{AdbError, AdbResult},
    path::VPath,
    vnode::NodeKind,
};

/// Has a list stand at `at`, through `writer`, for `len` elements to be stored there, each at its index, in order:
/// one that stands there already is kept, with its elements, whose places those stored take,
/// but one that holds more than `len` is cleared, so that none past that number survives.
///
/// Public only so that the code the derive generates can call it from the user's crate;
/// it is **not** part of the stable API.
#[doc(hidden)]
pub fn list_for<W: Writer>(writer: &W, at: &VPath, len: usize) -> AdbResult<()> {
    writer.ensure_container(at, true)?;

    if writer.len_at(at)? > len {
        clear_container(writer, at, true)?;
    }

    Ok(())
}

/// How many elements the list at `at` holds, for a type to load from it: `most` at most, or the read fails.
/// Where nothing stands, it holds none if the type `may_be_missing`, and the read fails otherwise.
///
/// Public only so that the code the derive generates can call it from the user's crate;
/// it is **not** part of the stable API.
#[doc(hidden)]
#[inline]
pub fn elements_at<R: Reader>(reader: &R, at: &VPath, most: usize, may_be_missing: bool) -> AdbResult<usize> {
    if may_be_missing && !reader.exists_at(at)? {
        return Ok(0);
    }

    let len = reader.len_at(at)?;
    if len > most {
        return Err(of_another_length(reader, at, most));
    }

    Ok(len)
}

/// Fails unless a list of `len` elements, no more and no fewer, stands at `at`.
#[inline]
pub(super) fn elements_of<R: Reader>(reader: &R, at: &VPath, len: usize) -> AdbResult<()> {
    let held = reader.len_at(at)?;
    if held != len {
        return Err(of_another_length(reader, at, held.min(len)));
    }

    Ok(())
}

/// How many elements the list at `at` holds, if one stands there on which an untagged enum tries a tuple variant
/// that stores `most` elements: one that holds as many, or fewer if the last of them `may_be_missing`.
/// The variant fails to load from any other list, and so the enum reads none of its elements.
///
/// Public only so that the code the derive generates can call it from the user's crate;
/// it is **not** part of the stable API.
#[doc(hidden)]
#[inline]
pub fn elements_if_list<R: Reader>(
    reader: &R,
    at: &VPath,
    most: usize,
    may_be_missing: bool,
) -> AdbResult<Option<usize>> {
    if reader.kind_at(at)? != Some(NodeKind::List) {
        return Ok(None);
    }

    let len = reader.len_at(at)?;
    let taken = len == most || (len < most && may_be_missing);

    Ok(taken.then_some(len))
}

/// The error of a type that loads from the list at `at`, which holds more elements than the type has, or fewer.
/// It tells of the one at `first`: the first that the type does not know, or the first that the list lacks.
#[cold]
fn of_another_length<R: Reader>(reader: &R, at: &VPath, first: usize) -> AdbError {
    unexpected(reader, &at.child_index(first as u64), "the end of the list")
}

#[cfg(test)]
mod tests {
    use std::{fmt::Debug, sync::Arc};

    use super::*;
    use crate::{
        access::{ArchivedReader, MemTree},
        codec::{self, Depth, Layout},
        data::Scalar,
    };

    /// The value `{ n: 5, none: null, empty: [], xs: [1, [2]] }`.
    fn sample() -> MemTree {
        let writer = MemTree::new();
        let at = |name| VPath::root().child_name(name);

        writer.put_scalar(&at("n"), Scalar::I64(5)).unwrap();
        writer.put_scalar(&at("none"), Scalar::Null).unwrap();
        writer.ensure_container(&at("empty"), true).unwrap();
        writer.put_scalar(&at("xs").child_index(0), Scalar::I64(1)).unwrap();
        writer
            .put_scalar(&at("xs").child_index(1).child_index(0), Scalar::I64(2))
            .unwrap();

        writer
    }

    /// What `answer` tells: its value, or the message of its error.
    fn told<T>(answer: AdbResult<T>) -> Result<T, String> {
        answer.map_err(|error| error.to_string())
    }

    /// Asserts that `asked`, on each path of `cases`, answers what stands after it,
    /// of a value being built as of a stored one.
    // A test writer, single-threaded, behind the `Arc<dyn Reader>` an accessor holds.
    #[allow(clippy::arc_with_non_send_sync)]
    fn assert_answers<T: PartialEq + Debug>(
        cases: Vec<(&str, Result<T, &str>)>,
        asked: impl Fn(&Arc<dyn Reader>, &VPath) -> AdbResult<T>,
    ) {
        let blob = codec::encode(&sample().into_value(), Layout::NEWEST, Depth::default()).unwrap();
        let stored: Arc<dyn Reader> = Arc::new(ArchivedReader::new(blob, 0, Depth::default()).unwrap());
        let built: Arc<dyn Reader> = Arc::new(sample());

        for (path, expected) in cases {
            let at = VPath::parse(path).unwrap();
            let expected = expected.map_err(String::from);

            assert_eq!(told(asked(&stored, &at)), expected, "in a stored value, at '{path}'");
            assert_eq!(
                told(asked(&built, &at)),
                expected,
                "in a value being built, at '{path}'"
            );
        }
    }

    #[test]
    fn a_type_loads_from_a_list_that_holds_no_more_elements_than_it_has() {
        for may_be_missing in [false, true] {
            assert_answers(
                vec![
                    ("empty", Ok(0)),
                    ("xs[1]", Ok(1)),
                    ("xs", Ok(2)),
                    ("n", Err("unexpected vnode at 'n': expected list, found leaf")),
                    ("none", Err("unexpected vnode at 'none': expected list, found leaf")),
                    ("", Err("unexpected vnode at '': expected list, found object")),
                ],
                |reader, at| elements_at(reader, at, 2, may_be_missing),
            );

            // The first element that the type does not know is told, whatever it is.
            assert_answers(
                vec![
                    ("empty", Ok(0)),
                    ("xs[1]", Ok(1)),
                    (
                        "xs",
                        Err("unexpected vnode at 'xs[1]': expected the end of the list, found list"),
                    ),
                ],
                |reader, at| elements_at(reader, at, 1, may_be_missing),
            );
        }

        // Where nothing stands, a type whose parts may all be missing loads none of them.
        // Below a leaf, nothing stands either: the type that holds this one tells of the leaf.
        let absent = ["missing", "missing/further[1]", "xs[2]", "n/x"];
        assert_answers(absent.map(|path| (path, Ok(0))).to_vec(), |reader, at| {
            elements_at(reader, at, 2, true)
        });

        assert_answers(
            vec![
                ("missing", Err("path not found: missing")),
                ("xs[2]", Err("path not found: xs[2]")),
                ("n/x", Err("unexpected vnode at 'n': expected object, found leaf")),
            ],
            |reader, at| elements_at(reader, at, 2, false),
        );
    }

    #[test]
    fn a_tuple_or_an_array_needs_a_list_of_its_own_length() {
        assert_answers(
            vec![
                (
                    "xs",
                    Err("unexpected vnode at 'xs[1]': expected the end of the list, found list"),
                ),
                ("xs[1]", Ok(())),
                ("empty", Err("path not found: empty[0]")),
                ("missing", Err("path not found: missing")),
                ("n", Err("unexpected vnode at 'n': expected list, found leaf")),
            ],
            |reader, at| elements_of(reader, at, 1),
        );
    }

    #[test]
    fn an_untagged_enum_tries_a_tuple_variant_on_a_list_from_which_it_may_load() {
        for may_be_missing in [false, true] {
            assert_answers(
                vec![
                    ("empty", Ok(may_be_missing.then_some(0))),
                    ("xs[1]", Ok(Some(1))),
                    ("xs", Ok(None)),
                    ("n", Ok(None)),
                    ("none", Ok(None)),
                    ("", Ok(None)),
                    ("missing", Ok(None)),
                ],
                |reader, at| elements_if_list(reader, at, 1, may_be_missing),
            );
        }
    }

    #[test]
    fn a_list_is_kept_for_as_many_elements_as_it_holds_or_more_and_cleared_for_fewer() {
        // A path, a number of elements, then how many the list there holds, once readied for them.
        for (path, len, held) in [
            ("new", 1, Ok(0)),
            ("empty", 0, Ok(0)),
            ("empty", 1, Ok(0)),
            ("xs[1]", 1, Ok(1)),
            ("xs", 2, Ok(2)),
            ("xs", 3, Ok(2)),
            // The writer that builds a value drops nothing that an earlier write placed there (`clear_container`).
            ("xs", 1, Err("unexpected vnode at 'xs': expected leaf, found list")),
        ] {
            let writer = sample();
            let at = VPath::parse(path).unwrap();
            let readied = list_for(&writer, &at, len).and_then(|()| writer.len_at(&at));

            assert_eq!(told(readied), held.map_err(String::from), "'{path}', for {len}");
        }
    }
}
