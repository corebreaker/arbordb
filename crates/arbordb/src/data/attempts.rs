//! [`Attempts`]: why the variants of an untagged enum did not load a value, each of them tried in turn.
//!
//! A variant that does not take a sound value gives way to the next one,
//! and where none takes it, the enum tells so ([`AdbError::VariantNotFound`]).
//! But a variant may fail as well because the value cannot be read: its bytes are damaged, say, or its file is gone,
//! or it is nested deeper than the database takes a value.
//! The next variant is tried all the same, and may load the value, as one that does not read the damaged part does.
//! Where none does, the enum fails by the error of the read:
//! its caller would otherwise believe that the value is sound, and of another type.
//!
//! Where nothing stands, a variant that may lead back to the enum is not tried at all, since it might never end:
//! [`AData::MAY_NOT_END`](super::AData::MAY_NOT_END) tells such a variant.

use crate::{
    access::{unexpected, Reader},
    error::{AdbError, AdbResult},
    path::VPath,
};

/// The attempts of an untagged enum to load a value as one of its variants, each of which has failed so far.
///
/// Public only so that the code the derive generates can note them from the user's crate;
/// it is **not** part of the stable API.
#[doc(hidden)]
#[derive(Default)]
pub struct Attempts {
    /// The first error that tells that the value cannot be read, if any does.
    unread:  Option<AdbError>,
    /// Whether nothing stands where the enum loads from, once a variant has asked.
    nothing: Option<bool>,
}

impl Attempts {
    /// Notes that a variant failed to load the value, by `error`.
    #[inline]
    pub fn failed(&mut self, error: AdbError) {
        if self.unread.is_none() && tells_of_the_read(&error) {
            self.unread = Some(error);
        }
    }

    /// Whether nothing stands at `at`, from which the enum loads through `reader`.
    /// The first variant that asks has it looked at, once for them all:
    /// an enum that loads by a variant declared before does not pay for it.
    #[inline]
    pub fn on_nothing<R: Reader>(&mut self, reader: &R, at: &VPath) -> AdbResult<bool> {
        if let Some(nothing) = self.nothing {
            return Ok(nothing);
        }

        let nothing = !reader.exists_at(at)?;
        self.nothing = Some(nothing);

        Ok(nothing)
    }

    /// The error of the enum, none of whose variants loaded the value at `at` through `reader`:
    /// `expecting` is what the enum says that it takes, if it does.
    /// Where nothing stands at `at`, it is the error of any type loaded from there.
    #[cold]
    pub fn into_error<R: Reader>(self, reader: &R, at: &VPath, expecting: Option<&'static str>) -> AdbError {
        if let Some(error) = self.unread {
            return error;
        }

        match unexpected(reader, at, "a value of the enum") {
            // A vnode stands at `at`, of whatever kind.
            AdbError::UnexpectedNode {
                path,
                ..
            } if path == *at => AdbError::VariantNotFound {
                path,
                tag: None,
                expecting,
            },
            error => error,
        }
    }
}

/// Whether `error` tells that a value cannot be read, whatever the type that it is loaded as,
/// rather than that the value is not of that type.
fn tells_of_the_read(error: &AdbError) -> bool {
    matches!(
        error,
        AdbError::Corrupt(_)
            | AdbError::Engine(_)
            | AdbError::Io(_)
            | AdbError::PermissionDenied(_)
            | AdbError::ReopenRequired
            | AdbError::SchemaMismatch(_)
            | AdbError::Tampered(_)
            | AdbError::TooDeep { .. }
            | AdbError::ValueNotFound(_)
    )
}

#[cfg(test)]
mod tests {
    use std::{assert_matches, io};

    use super::*;
    use crate::{
        access::{MemTree, Writer},
        data::Scalar,
    };

    /// The error of an enum loaded from `path` in `{ amount: 5 }`, whose variants failed by each of `errors` in turn.
    fn error_at(path: &str, errors: impl IntoIterator<Item = AdbError>, expecting: Option<&'static str>) -> AdbError {
        let reader = MemTree::new();
        reader
            .put_scalar(&VPath::root().child_name("amount"), Scalar::I64(5))
            .unwrap();

        let mut attempts = Attempts::default();
        for error in errors {
            attempts.failed(error);
        }

        attempts.into_error(&reader, &VPath::parse(path).unwrap(), expecting)
    }

    /// Each error by which a variant tells that a sound value is not of its type.
    fn of_another_type() -> [AdbError; 7] {
        [
            AdbError::PathNotFound(VPath::root()),
            AdbError::UnexpectedNode {
                path:     VPath::root(),
                expected: "leaf",
                found:    "object",
            },
            AdbError::TypeMismatch {
                expected: "i64",
                found:    "str",
            },
            AdbError::UnexpectedKey(VPath::root().child_name("five")),
            AdbError::Conversion(String::from("5 is odd")),
            AdbError::CannotAccess(String::from("it comes back")),
            AdbError::VariantNotFound {
                path:      VPath::root(),
                tag:       None,
                expecting: Some("a variant of another enum"),
            },
        ]
    }

    #[test]
    fn a_sound_value_that_no_variant_takes_is_told_by_its_path_and_by_what_the_enum_expects() {
        assert_eq!(
            error_at("amount", of_another_type(), None).to_string(),
            "no variant takes the value at 'amount'"
        );
        assert_eq!(
            error_at("amount", of_another_type(), Some("an amount")).to_string(),
            "no variant takes the value at 'amount': expected an amount"
        );

        // An enum with no variant tries none.
        assert_eq!(
            error_at("amount", [], None).to_string(),
            "no variant takes the value at 'amount'"
        );
    }

    #[test]
    fn where_nothing_stands_an_enum_fails_as_any_type_does() {
        assert_matches!(
            error_at("price", of_another_type(), Some("an amount")),
            AdbError::PathNotFound(path) if path.to_string() == "price"
        );
        assert_eq!(
            error_at("amount/units", of_another_type(), Some("an amount")).to_string(),
            "unexpected vnode at 'amount': expected object, found leaf"
        );
    }

    #[test]
    fn the_first_variant_that_asks_whether_nothing_stands_has_it_looked_at_for_them_all() {
        let reader = MemTree::new();
        let [amount, price] = ["amount", "price"].map(|name| VPath::root().child_name(name));
        reader.put_scalar(&amount, Scalar::I64(5)).unwrap();

        for (at, nothing) in [(&amount, false), (&price, true)] {
            let mut attempts = Attempts::default();
            assert_eq!(attempts.on_nothing(&reader, at).unwrap(), nothing);

            // A second look would find another answer: the vnode is gone, or stands there.
            reader.remove(&amount).unwrap();
            reader.put_scalar(&price, Scalar::I64(5)).unwrap();
            assert_eq!(attempts.on_nothing(&reader, at).unwrap(), nothing);

            reader.remove(&price).unwrap();
            reader.put_scalar(&amount, Scalar::I64(5)).unwrap();
        }
    }

    #[test]
    fn a_value_that_cannot_be_read_is_told_by_the_first_error_that_says_so() {
        let corrupt = |what: &str| AdbError::Corrupt(String::from(what));
        let errors = of_another_type()
            .into_iter()
            .chain([corrupt("first"), corrupt("second")])
            .chain(of_another_type());

        assert_matches!(error_at("amount", errors, Some("an amount")), AdbError::Corrupt(what) if what == "first");

        // A value nested deeper than the database takes is no more one of another type.
        let errors = of_another_type().into_iter().chain([
            AdbError::TooDeep {
                max_depth: 128,
            },
            corrupt("second"),
        ]);

        assert_matches!(
            error_at("amount", errors, None),
            AdbError::TooDeep {
                max_depth: 128,
            }
        );

        // Nor is one whose file the system fails to read, or that an earlier failure keeps from being read.
        for failure in [
            AdbError::Io(io::Error::other("the disk is gone")),
            AdbError::ReopenRequired,
        ] {
            let told = failure.to_string();
            let errors = of_another_type().into_iter().chain([failure, corrupt("second")]);

            assert_eq!(error_at("amount", errors, None).to_string(), told);
        }
    }
}
