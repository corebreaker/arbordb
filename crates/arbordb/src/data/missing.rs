//! What the `load` of a type asks first, where the vnode that it should load from may be missing, or of another kind,
//! and none of its parts would tell: [`container_or_nothing`] and [`within_reach`].
//!
//! A type loads its parts, the fields of a struct or the elements of a variant, each from its place,
//! and none of these reads tells the kind of the vnode that should hold them all:
//! below a leaf, a part is as missing as it is from an object that lacks it.
//! One part that must be there is enough to have the `load` fail, by an error that tells what stands in its way.
//! But where each may be missing, as an option may, or a field with a `default`,
//! the `load` would give the value by default, whatever is stored there.
//! An untagged enum that tries such a type first would so load the values of its other variants as that one,
//! and lose them with no error.
//!
//! So the derive has such a type look at its own vnode first.
//! [`AData::MAY_BE_MISSING`](super::AData::MAY_BE_MISSING) tells which of its parts may be missing:
//! a type with a part that must be there does not look, and pays nothing.
//! Where nothing stands, such a type loads all the same, with the default of each of its parts:
//! an application may add a field of such a type to another one, and read the values that it stored before.
//!
//! Where nothing stands, a type that holds itself, behind a box, would ask for itself one step further down each time,
//! and never end: no read would stop it. An untagged enum stops there, since it tries none of the variants
//! that may lead back to it ([`AData::MAY_NOT_END`](super::AData::MAY_NOT_END)).
//! A struct has no other choice: a `load` that goes further down than any value does then fails.

use crate::{
    access::{unexpected, Reader},
    codec::MAX_DEPTH,
    error::{AdbError, AdbResult},
    path::VPath,
    vnode::NodeKind,
};

use std::any::type_name;

/// How many steps below the root of a value a type may load from, where no vnode stands more than [`MAX_DEPTH`] below:
/// the others are for the types that load from nothing there, each of which may hold another one.
const DEEPEST: usize = MAX_DEPTH as usize + 16;

/// Fails where a vnode of another kind than `needed`, that of a container, stands at `at`:
/// it passes on such a container, and where nothing stands.
///
/// Public only so that the code the derive generates can call it from the user's crate;
/// it is **not** part of the stable API.
#[doc(hidden)]
#[inline]
pub fn container_or_nothing<R: Reader>(reader: &R, at: &VPath, needed: NodeKind) -> AdbResult<()> {
    match reader.kind_at(at)? {
        Some(found) if found != needed => Err(unexpected(reader, at, needed.as_str())),
        _ => Ok(()),
    }
}

/// Fails where the `load` of a `T` asks for a path so far down that it only goes on where nothing stands,
/// and would never end.
///
/// Public only so that the code the derive generates can call it from the user's crate;
/// it is **not** part of the stable API.
#[doc(hidden)]
#[inline]
pub fn within_reach<T>(at: &VPath) -> AdbResult<()> {
    if at.len() > DEEPEST {
        return Err(endless::<T>());
    }

    Ok(())
}

/// The error of the `load` of a `T` that would never end.
#[cold]
fn endless<T>() -> AdbError {
    AdbError::CannotAccess(format!(
        "the load of `{}` leads back to it where nothing stands, further down each time, and would never end",
        type_name::<T>()
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        access::{ArchivedReader, MemWriter, Writer},
        codec,
        data::Scalar,
    };

    /// The value `{ n: 5, none: null, xs: [{}] }`.
    fn sample() -> MemWriter {
        let writer = MemWriter::new();
        let at = |name| VPath::root().child_name(name);

        writer.put_scalar(&at("n"), Scalar::I64(5)).unwrap();
        writer.put_scalar(&at("none"), Scalar::Null).unwrap();
        writer.ensure_container(&at("xs"), true).unwrap();
        writer.ensure_container(&at("xs").child_index(0), false).unwrap();

        writer
    }

    #[test]
    fn a_container_of_the_kind_passes_and_so_does_nothing_but_no_vnode_of_another_kind() {
        // A path, then what stands there, where it is not a container of the kind needed: an object, then a list.
        let cases = [
            ("", [None, Some("object")]),
            ("xs", [Some("list"), None]),
            ("xs[0]", [None, Some("object")]),
            ("n", [Some("leaf"), Some("leaf")]),
            ("none", [Some("leaf"), Some("leaf")]),
            ("missing", [None, None]),
            ("missing/further[1]", [None, None]),
            ("xs[1]", [None, None]),
            // Nothing stands below a leaf: the type that holds this one tells of the leaf.
            ("n/x", [None, None]),
        ];

        let built = sample();
        let stored = ArchivedReader::new(codec::encode(&sample().into_value()).unwrap(), 0).unwrap();

        for (path, found) in cases {
            let at = VPath::parse(path).unwrap();

            for (needed, found) in [NodeKind::Object, NodeKind::List].into_iter().zip(found) {
                let refusal = found.map(|found| {
                    format!(
                        "unexpected vnode at '{path}': expected {}, found {found}",
                        needed.as_str()
                    )
                });
                let told = |answer: AdbResult<()>| answer.err().map(|error| error.to_string());

                assert_eq!(told(container_or_nothing(&stored, &at, needed)), refusal);
                assert_eq!(told(container_or_nothing(&built, &at, needed)), refusal);
            }
        }
    }

    #[test]
    fn a_load_reaches_past_the_deepest_vnode_and_no_further_than_a_type_that_ends() {
        let steps = |count| (0..count).fold(VPath::root(), |at, _| at.child_name("next"));

        for count in [0, 1, MAX_DEPTH as usize, MAX_DEPTH as usize + 1, DEEPEST] {
            assert!(
                within_reach::<i64>(&steps(count)).is_ok(),
                "{count} steps below the root"
            );
        }

        assert_eq!(
            within_reach::<i64>(&steps(DEEPEST + 1)).unwrap_err().to_string(),
            "impossible access: the load of `i64` leads back to it where nothing stands, further down each time, \
             and would never end"
        );
    }
}
