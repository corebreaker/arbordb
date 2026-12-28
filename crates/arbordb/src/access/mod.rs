//! Access traits and cursors over a single value's vnode tree.
//!
//! A value is one blob; navigation inside it is by [`VPath`](crate::path::VPath).
//! The [`Reader`] / [`Writer`] traits are what `AData` and the generated accessors
//! are written against — backed on reads by a zero-copy cursor over a stored blob,
//! and on writes by a value in memory, [`MemTree`],
//! which also serves to test an `AData` written by hand, with no database.
//! [`store`](store()) stores a value through the writer of a mutable accessor in one write,
//! where `AData::store` writes it one vnode at a time.

mod archived;
#[cfg(test)]
mod edits;
mod in_place;
mod mem_tree;
mod meter;
mod mut_cursor;
mod reader;
mod replacement;
mod room;
mod store;
mod tree;
mod unexpected;
mod writer;

pub(crate) use self::{
    archived::ArchivedReader,
    in_place::InPlace,
    meter::Meter,
    mut_cursor::MutCursor,
    replacement::{append, replace},
    room::make_room,
    store::{in_one_write, read_many},
    tree::{Tree, Vnode},
    unexpected::unexpected,
};
pub use self::{mem_tree::MemTree, reader::Reader, store::store, writer::Writer};
