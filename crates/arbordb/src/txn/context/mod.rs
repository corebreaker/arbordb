//! The virtual-filesystem write helpers backing the public [`WriteTxn`] ops.
//!
//! These routines operate on the raw [`DataTable`] through a [`Context`] —
//! resolving, linking, rewriting, and cascading over directory and file nodes — rather than on `&self`.
//! Grouping them here keeps them off [`WriteTxn`]'s surface while letting each public op compose them.
//!
//! [`WriteTxn`]: crate::txn::WriteTxn
//! [`DataTable`]: ctx::DataTable

mod ctx;
mod directory;
mod journal;
mod subtree;
mod write_buffer;

#[cfg(feature = "permissions")]
mod check_memo;

#[cfg(feature = "permissions")]
mod owned;

pub(super) mod table;

pub(super) use ctx::Context;
pub(super) use directory::Directory;
pub(super) use journal::Journal;
pub(super) use write_buffer::WriteBuffer;

#[cfg(feature = "permissions")]
pub(super) use {check_memo::CheckMemo, owned::Owned};
