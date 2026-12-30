//! [`Location`]: where a read finds its a-node, at a path, or wherever the a-node of a key or of a link stands.

use std::fmt::{Debug, Display, Formatter, Result as FmtResult};

use super::{APath, At};
use crate::{tables::TableId, AKey, FKey};

/// Where a read finds its a-node: at an access path, or wherever the a-node of a key, or of a link, stands.
///
/// Every read of a transaction, or of a [rooted view](crate::txn::RootedRead), takes one,
/// through [`IntoLocation`](super::IntoLocation), which a path, a string, an [`AKey`] and an [`FKey`] have as they are.
/// Only code that takes any of them needs to name it:
///
/// ```
/// use arbordb::{path::Location, txn::ReadTxn, AKey, AdbResult};
///
/// /// The author of an article, which tells it by a path, by a key or by a link.
/// fn name_of(r: &ReadTxn, author: &Location) -> AdbResult<Option<String>> {
///     r.get_as(author, "name")
/// }
/// ```
#[derive(Clone, PartialEq, Eq, Hash)]
pub struct Location {
    /// What tells the a-node, in place of its path or beside it.
    told: Told,
    /// The path of the a-node, from the root of the table, where it is told by its path.
    /// Beside a key or a link, the root of the view that the read goes through, or that of the table:
    /// the read finds what stands at or under it, and nothing else.
    ///
    /// In each case, a view joins it to its own root, with no need to tell which case it is.
    path: APath,
}

/// What tells the a-node of a [`Location`].
#[derive(Clone, PartialEq, Eq, Hash)]
enum Told {
    /// Its path alone.
    Path,

    /// Its key, in the table of the transaction.
    Key(AKey),

    /// A link.
    Link {
        /// The table that the link leads to.
        table:   TableId,
        /// The key of the a-node there.
        akey:    AKey,
        /// Whether the read goes through a view, even one of the whole table.
        in_view: bool,
    },
}

impl Location {
    /// What it tells its a-node by.
    #[inline]
    pub(crate) fn at(&self) -> At<'_> {
        match &self.told {
            Told::Path => At::Path(&self.path),
            Told::Key(akey) => At::Key {
                akey: *akey,
                view: &self.path,
            },
            Told::Link {
                table,
                akey,
                in_view,
            } => At::Link {
                table: table.as_str(),
                akey:  *akey,
                view:  in_view.then_some(&self.path),
            },
        }
    }

    /// This location as the view of root `root` takes it: its path is relative to that root,
    /// and its key, or its link, leads to what stands there, or below, alone.
    #[inline]
    pub(crate) fn within(&self, root: &APath) -> Self {
        let mut told = self.told.clone();
        if let Told::Link {
            in_view,
            ..
        } = &mut told
        {
            *in_view = true;
        }

        Self {
            told,
            path: root.join(&self.path),
        }
    }
}

impl From<APath> for Location {
    fn from(path: APath) -> Self {
        Self {
            told: Told::Path,
            path,
        }
    }
}

impl From<AKey> for Location {
    fn from(akey: AKey) -> Self {
        Self {
            told: Told::Key(akey),
            path: APath::root(),
        }
    }
}

impl<T> From<&FKey<T>> for Location {
    fn from(link: &FKey<T>) -> Self {
        Self {
            told: Told::Link {
                table:   link.table().clone(),
                akey:    link.key(),
                in_view: false,
            },
            path: APath::root(),
        }
    }
}

impl<T> From<FKey<T>> for Location {
    fn from(link: FKey<T>) -> Self {
        Self::from(&link)
    }
}

impl Display for Location {
    fn fmt(&self, f: &mut Formatter<'_>) -> FmtResult {
        Display::fmt(&self.at(), f)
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

    /// A link to a value of the table `users`.
    fn link() -> FKey {
        FKey::recorded("users", AKey::generate()).unwrap()
    }

    #[test]
    fn it_prints_as_its_path_as_its_key_or_as_its_link() {
        let akey = AKey::generate();
        let link = link();

        for (location, text) in [
            (Location::from(path("/users/ann")), String::from("users/ann")),
            (Location::from(akey), akey.to_string()),
            (Location::from(&link), link.to_string()),
            (Location::from(link.clone()), link.to_string()),
        ] {
            assert_eq!(location.to_string(), text);
            assert_eq!(format!("{location:?}"), format!("Location(\"{text}\")"));
        }
    }

    #[test]
    fn a_view_joins_a_path_to_its_root_and_keeps_a_key_or_a_link_below_it() {
        let akey = AKey::generate();
        let link = link();

        let at_path = Location::from(path("ann")).within(&path("users"));
        assert_eq!(at_path, Location::from(path("users/ann")));
        assert_eq!(at_path.to_string(), "users/ann");

        let at_key = Location::from(akey).within(&path("users"));
        assert_matches!(at_key.at(), At::Key { akey: key, view } if key == akey && *view == path("users"));
        assert_ne!(at_key, Location::from(akey));

        let at_link = Location::from(&link).within(&path("users"));
        assert_matches!(
            at_link.at(),
            At::Link { table: "users", akey, view: Some(view) } if akey == link.key() && *view == path("users")
        );
        assert_ne!(at_link, Location::from(&link));

        // The view of a view, whose root is relative to that of the other one.
        for (viewed, location) in [(at_key, Location::from(akey)), (at_link, Location::from(&link))] {
            assert_eq!(viewed.within(&path("org")), location.within(&path("org/users")));
        }
    }

    #[test]
    fn a_view_of_the_whole_table_keeps_a_link_there_and_changes_nothing_of_a_key() {
        let akey = AKey::generate();
        let link = Location::from(link());

        assert_eq!(Location::from(akey).within(&APath::root()), Location::from(akey));

        assert_matches!(
            link.at(),
            At::Link {
                view: None,
                ..
            }
        );
        assert_matches!(link.within(&APath::root()).at(), At::Link { view: Some(view), .. } if view.is_root());
    }
}
