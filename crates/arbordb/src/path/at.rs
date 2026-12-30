//! [`At`]: what a read is told its a-node by, as it goes through the table that holds it.

use std::fmt::{Display, Formatter, Result as FmtResult};

use super::APath;
use crate::{fkey, AKey, FKey};

/// What a read is told its a-node by: what a [`Location`](super::Location) holds, or a link that is followed, borrowed.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum At<'l> {
    /// The path of the a-node, from the root of the table.
    Path(&'l APath),

    /// Its key, in the table of the transaction.
    Key {
        /// The key.
        akey: AKey,
        /// The root of the view that the read goes through, or that of the table:
        /// the read finds what stands at or under it, and nothing else.
        view: &'l APath,
    },

    /// A link, which tells the table too.
    Link {
        /// The identifier of the table that the link leads to.
        table: &'l str,
        /// The key of the a-node there.
        akey:  AKey,
        /// The root of the view that the read goes through, if it goes through one:
        /// it finds what stands at or under it, in the table of the transaction, and nothing else.
        view:  Option<&'l APath>,
    },
}

impl At<'_> {
    /// The identifier of the table that a read goes to, where that is another one than `own`,
    /// the table of its transaction: a link leads there, unless a view keeps the read in its own table.
    #[inline]
    pub(crate) fn other_table(&self, own: &str) -> Option<&str> {
        match *self {
            At::Link {
                table,
                view: None,
                ..
            } if table != own => Some(table),
            _ => None,
        }
    }

    /// Whether it is the root of the table that a read goes through,
    /// which stands there even before anything is written, with no entry of its own.
    ///
    /// Never by a link, which leads to what has an entry alone:
    /// the version of the database that is read may hold no table there.
    pub(crate) fn is_root(&self) -> bool {
        match *self {
            At::Path(path) => path.is_root(),
            At::Key {
                akey,
                view,
            } => akey == AKey::ROOT && view.is_root(),
            At::Link {
                ..
            } => false,
        }
    }
}

impl<'l, T> From<&'l FKey<T>> for At<'l> {
    #[inline]
    fn from(link: &'l FKey<T>) -> Self {
        At::Link {
            table: link.table_id(),
            akey:  link.key(),
            view:  None,
        }
    }
}

impl Display for At<'_> {
    fn fmt(&self, f: &mut Formatter<'_>) -> FmtResult {
        match *self {
            At::Path(path) => Display::fmt(path, f),
            At::Key {
                akey,
                ..
            } => Display::fmt(&akey, f),
            At::Link {
                table,
                akey,
                ..
            } => fkey::print(table, akey, f),
        }
    }
}
