//! Access traits and cursors over a single value's vnode tree.
//!
//! A value is one blob; navigation inside it is by [`VPath`](crate::path::VPath).
//! The [`Reader`] / [`Writer`] traits are what `AData` and the generated accessors
//! are written against — backed on reads by a zero-copy cursor over a stored blob,
//! and on writes by an in-memory value builder.
//! [`store`](store()) stores a value through the writer of a mutable accessor in one write,
//! where `AData::store` writes it one vnode at a time.

mod archived;
#[cfg(test)]
mod edits;
mod in_place;
mod mem;
mod meter;
mod mut_cursor;
mod reader;
mod replacement;
mod store;
mod tree;
mod unexpected;
mod writer;

pub(crate) use self::{
    archived::ArchivedReader,
    in_place::InPlace,
    mem::MemWriter,
    meter::Meter,
    mut_cursor::MutCursor,
    replacement::{append, replace},
    tree::{Tree, Vnode},
    unexpected::unexpected,
};
pub use self::{reader::Reader, store::store, writer::Writer};
