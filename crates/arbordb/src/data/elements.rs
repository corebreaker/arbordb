//! What a type that tells how many elements it has asks of the list that stores it: a tuple, or an array.
//!
//! The elements of a list have no name. A struct ignores the fields that it does not know,
//! each of which tells what it is; nothing tells what an element past the last one of the type is:
//! it would be lost with no error.
//! So a tuple and an array load from a list of their own length alone ([`elements_of`]).
//!
//! A `store` that finds a longer list in its place clears it first ([`list_for`]), as that of a `Vec` does:
//! what it stores would otherwise be a list that it does not load.

use super::clear::clear_container;

use crate::{
    access::{unexpected, Reader, Writer},
    error::{AdbError, AdbResult},
    path::VPath,
};

/// Has a list stand at `at`, through `writer`, for `len` elements to be stored there, each at its index, in order:
/// one that stands there already is kept, with its elements, whose places those stored take,
/// but one that holds more than `len` is cleared, so that none past that number survives.
pub(super) fn list_for<W: Writer>(writer: &W, at: &VPath, len: usize) -> AdbResult<()> {
    writer.ensure_container(at, true)?;

    if writer.len_at(at)? > len {
        clear_container(writer, at, true)?;
    }

    Ok(())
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

/// The error of a type that loads from the list at `at`, which holds more elements than the type has, or fewer.
/// It tells of the one at `first`: the first that the type does not know, or the first that the list lacks.
#[cold]
fn of_another_length<R: Reader>(reader: &R, at: &VPath, first: usize) -> AdbError {
    unexpected(reader, &at.child_index(first as u64), "the end of the list")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        access::{ArchivedReader, MemWriter},
        codec::{self, Depth},
        data::Scalar,
    };

    use std::{fmt::Debug, sync::Arc};

    /// The value `{ n: 5, none: null, empty: [], xs: [1, [2]] }`.
    fn sample() -> MemWriter {
        let writer = MemWriter::new(Depth::default());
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
        let blob = codec::encode(&sample().into_value(), Depth::default()).unwrap();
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
