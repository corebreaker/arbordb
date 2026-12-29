//! [`Location`]: where a read finds its a-node, at a path, or wherever the a-node of a key stands.

use std::fmt::{Debug, Display, Formatter, Result as FmtResult};

use super::APath;
use crate::{error::AdbError, AKey};

/// Where a read finds its a-node: at an access path, or wherever the a-node of a key stands.
///
/// Every read of a transaction, or of a [rooted view](crate::txn::RootedRead), takes one,
/// through [`IntoLocation`](super::IntoLocation), which a path, a string and an [`AKey`] have as they are.
/// Only code that takes either of them needs to name it:
///
/// ```
/// use arbordb::{path::Location, txn::ReadTxn, AKey, AdbResult};
///
/// /// The author of an article, which tells it by a path or by a key.
/// fn name_of(r: &ReadTxn, author: &Location) -> AdbResult<Option<String>> {
///     r.get_as(author, "name")
/// }
/// ```
#[derive(Clone, PartialEq, Eq, Hash)]
pub struct Location {
    /// The key of the a-node, where it is told by its key.
    akey: Option<AKey>,
    /// The path of the a-node, from the root of the table, where it is told by its path.
    /// Beside a key, the root of the view that the read goes through, or that of the table:
    /// the read finds what stands at or under it, and nothing else.
    ///
    /// In either case, a view joins it to its own root: with no need to tell which case it is,
    /// a read through a view, in the caches, takes some hundredths less of its time.
    path: APath,
}

/// What a [`Location`] tells its a-node by.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum At<'l> {
    /// The path of the a-node, from the root of the table.
    Path(&'l APath),

    /// Its key.
    Key {
        /// The key.
        akey: AKey,
        /// The root of the view that the read goes through, or that of the table:
        /// the read finds what stands at or under it, and nothing else.
        view: &'l APath,
    },
}

impl Location {
    /// What it tells its a-node by.
    #[inline]
    pub(crate) fn at(&self) -> At<'_> {
        match self.akey {
            None => At::Path(&self.path),
            Some(akey) => At::Key {
                akey,
                view: &self.path,
            },
        }
    }

    /// This location as the view of root `root` takes it: its path is relative to that root,
    /// and its key leads to what stands there, or below, alone.
    #[inline]
    pub(crate) fn within(&self, root: &APath) -> Self {
        Self {
            akey: self.akey,
            path: root.join(&self.path),
        }
    }

    /// Whether it is the root of the table, which stands even before anything is written there.
    pub(crate) fn is_root(&self) -> bool {
        self.path.is_root() && self.akey.is_none_or(|akey| akey == AKey::ROOT)
    }

    /// The error of a read that needs an a-node there, and finds none.
    pub(crate) fn not_found(self) -> AdbError {
        match self.akey {
            None => AdbError::ValueNotFound(self.path),
            Some(akey) => AdbError::KeyNotFound(akey),
        }
    }
}

impl From<APath> for Location {
    fn from(path: APath) -> Self {
        Self {
            akey: None,
            path,
        }
    }
}

impl From<AKey> for Location {
    fn from(akey: AKey) -> Self {
        Self {
            akey: Some(akey),
            path: APath::root(),
        }
    }
}

impl Display for Location {
    fn fmt(&self, f: &mut Formatter<'_>) -> FmtResult {
        match self.at() {
            At::Path(path) => Display::fmt(path, f),
            At::Key {
                akey,
                ..
            } => Display::fmt(&akey, f),
        }
    }
}

impl Debug for Location {
    fn fmt(&self, f: &mut Formatter<'_>) -> FmtResult {
        write!(f, "Location(\"{self}\")")
    }
}

#[cfg(test)]
mod tests {
    use std::assert_matches;

    use super::*;

    /// The path that `text` tells.
    fn path(text: &str) -> APath {
        APath::parse(text).unwrap()
    }

    #[test]
    fn it_prints_as_its_path_or_as_its_key() {
        let akey = AKey::generate();

        for (location, text) in [
            (Location::from(path("/users/ann")), String::from("users/ann")),
            (Location::from(akey), akey.to_string()),
        ] {
            assert_eq!(location.to_string(), text);
            assert_eq!(format!("{location:?}"), format!("Location(\"{text}\")"));
        }
    }

    #[test]
    fn a_view_joins_a_path_to_its_root_and_keeps_a_key_below_it() {
        let akey = AKey::generate();

        let at_path = Location::from(path("ann")).within(&path("users"));
        assert_eq!(at_path, Location::from(path("users/ann")));
        assert_eq!(at_path.to_string(), "users/ann");

        let at_key = Location::from(akey).within(&path("users"));
        assert_matches!(at_key.at(), At::Key { akey: key, view } if key == akey && *view == path("users"));
        assert_ne!(at_key, Location::from(akey));

        // The view of a view, whose root is relative to that of the other one.
        assert_eq!(
            at_key.within(&path("org")),
            Location::from(akey).within(&path("org/users"))
        );
    }

    #[test]
    fn the_root_of_the_table_is_the_root_by_its_path_and_by_its_key_but_not_through_a_view() {
        for location in [Location::from(APath::root()), Location::from(AKey::ROOT)] {
            assert!(location.is_root());
            assert!(!location.within(&path("users")).is_root());
        }

        assert!(!Location::from(path("users")).is_root());
        assert!(!Location::from(AKey::generate()).is_root());
    }

    #[test]
    fn what_is_not_found_is_told_by_its_path_or_by_its_key() {
        let akey = AKey::generate();

        let missing = Location::from(path("ann")).within(&path("users")).not_found();
        assert_matches!(missing, AdbError::ValueNotFound(told) if told == path("users/ann"));

        let missing = Location::from(akey).within(&path("users")).not_found();
        assert_matches!(missing, AdbError::KeyNotFound(told) if told == akey);
    }
}
