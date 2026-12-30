//! Rooted transaction views.
//!
//! [`ReadTxn::rooted`](super::ReadTxn::rooted) and
//! [`WriteTxn::rooted`](super::WriteTxn::rooted) return a [`RootedRead`] /
//! [`RootedWrite`] that interprets every access path relative to a fixed root:
//! each call joins `root` with the given path and forwards to the underlying
//! transaction, so `txn.rooted("users/alice")?.get_as("", "age")` reads
//! `users/alice`'s `age`. Resolution still walks from the table root each time
//! (the root is a path prefix, not a cached key), so a view stays correct even as
//! the tree under `root` is created or replaced.
//!
//! Neither a key nor a link has such a prefix: a read by one goes to the transaction with the root of the view
//! ([`InView`]), for it to find the directories that lead to the a-node, and `root` among them.
//!
//! A write view refuses to store a file at its own root, to remove it, and to move or copy onto or from it,
//! as its transaction refuses the table's root: the view would otherwise be left with no root to work under.
//!
//! A view borrows its transaction, so it must be dropped before the transaction
//! is committed. Views nest: `rooted` again to descend further.

mod in_view;
mod read;
mod write;

use self::in_view::InView;

pub use self::{read::RootedRead, write::RootedWrite};
