//! [`Draft`] — the entry of a file that [`access::store`](crate::access::store()) stores a value into,
//! edited in memory, so that the writes the value takes make one write of the file.
//!
//! `access::store` stores a value through the cursor of `WriteTxn::fetch_mut` as `AData::store` does,
//! one write at a time, but the cursor makes none of those writes in the transaction.
//! It takes a copy of its file's entry first ([`WriteTxn::open_draft_at`](super::WriteTxn::open_draft_at)),
//! checked as for a write; then each of its writes edits the copy as it would edit the file,
//! and each of its reads reads the copy, which holds what the writes before it put there.
//! Once the value is stored, the cursor writes the copy in place of the file's entry,
//! in one mutation of the transaction ([`WriteTxn::put_draft_at`](super::WriteTxn::put_draft_at)):
//! a unique index judges the value it lands, never a state it goes through,
//! and a refusal, or any failure, takes it back whole. A store that fails drops the copy, written nowhere,
//! and one whose writes left the copy as it was writes nothing.
//!
//! So goes an operation of an accessor that takes several writes, which looks in the copy for what to write
//! (`access::in_one_write`), and one that reads many vnodes there, and writes none (`access::read_many`).
//!
//! A scalar that keeps the byte width of the leaf there is patched in place, in the bytes of the entry.
//! The first write that changes the value in any other way decodes it: that write and those after it edit it so,
//! and it is encoded again once they are all made, rather than after each of them.
//! A store so takes a time in proportion to what it stores and to what the file holds,
//! however many writes it makes, and however deep the vnodes that they reach.

use std::sync::Arc;

use super::context::table::Patch;
use crate::{
    access::{InPlace, Meter, Reader, Tree, Vnode},
    codec::{ArchivedNode, ArchivedValue, Depth, Layout},
    data::{Needs, Scalar},
    engine::{entry_split, with_payload},
    error::AdbResult,
    path::{TreeIds, VPath},
};

/// A copy of the entry of a file, which the writes of a value stored into it edit in memory.
///
/// It copies no more than a write of the file would: the entry it is taken from is shared with the transaction's
/// write-back cache when the file is buffered there, and copied out of the engine's page otherwise;
/// the first write that patches it in place copies it, as a scalar write of the file does.
pub(crate) struct Draft {
    /// The entry of the file when the draft was taken.
    original: Arc<Vec<u8>>,
    /// What the writes of the store have made of it.
    edited:   Edited,
    /// What the scalars that they patched into the bytes of the entry need, even those that a later one replaced:
    /// the transaction takes back no note of it either (see [`WriteTxn::note_needs`](super::WriteTxn::note_needs)).
    needs:    Needs,
    /// The version of the layout that the value is encoded again in, if it is.
    layout:   Layout,
    /// Where the root of the value stands, and so how deep a read or a write goes into it.
    depth:    Depth,
    /// What the reads of the value have taken of the bytes of the entry.
    meter:    Meter,
    /// What the paths remember the vnodes of the value by, for as long as the draft holds it in the bytes of an entry.
    /// A scalar patched in place there moves none of them.
    ids:      TreeIds,
}

/// What the writes of a store have made of the entry of a file.
enum Edited {
    /// An entry still: the original, or the copy of it in which one of them patched a scalar first, then others.
    Entry(Option<Vec<u8>>),
    /// The value that the entry held, once one of them has changed it in any other way.
    Value(Box<Tree>),
}

/// What a [`Draft`] has to write.
pub(super) struct Change {
    /// The entry that the draft was taken from.
    pub(super) original: Arc<Vec<u8>>,
    /// The one that the writes of the store made of it.
    pub(super) edited:   Vec<u8>,
    /// What its scalars need. Those that the original holds too may be left out: what they need was noted before.
    pub(super) needs:    Needs,
}

/// The root vnode of the value that `entry`, the entry of a file, holds: it stands at `depth`.
fn root(entry: &[u8], depth: Depth) -> AdbResult<ArchivedNode<'_>> {
    let (_, payload) = entry_split(entry)?;

    Ok(ArchivedValue::new(payload, depth)?.root())
}

impl Draft {
    /// A draft of `entry`, the entry of a file, the root of whose value stands at `depth`,
    /// in a database whose values are written in the layout `layout`.
    pub(super) fn new(entry: Arc<Vec<u8>>, layout: Layout, depth: Depth) -> Self {
        Self {
            original: entry,
            edited: Edited::Entry(None),
            needs: Needs::NONE,
            layout,
            depth,
            meter: Meter::default(),
            ids: TreeIds::default(),
        }
    }

    /// Hands `read` a reader of the value that the draft holds.
    pub(crate) fn read<R>(&self, read: impl FnOnce(&dyn Reader) -> AdbResult<R>) -> AdbResult<R> {
        match &self.edited {
            Edited::Entry(patched) => {
                let root = root(patched.as_ref().unwrap_or(&self.original), self.depth)?;

                read(&InPlace::begin(root, &self.meter, self.ids.in_state(0))?)
            }
            Edited::Value(value) => read(value.as_ref()),
        }
    }

    /// Sets `scalar` at `at` in the value that the draft holds:
    /// patched in place when that is in the bytes of an entry, and the scalar keeps the byte width of the leaf there.
    /// A value with no room for the scalar at `at` refuses it, and is left as it was.
    pub(crate) fn put_scalar(&mut self, at: &VPath, scalar: Scalar) -> AdbResult<()> {
        if let Edited::Entry(patched) = &mut self.edited {
            let entry = patched.as_ref().unwrap_or(&self.original);
            if let Some(patch) = Patch::new(entry, at, &scalar, self.depth, Some(self.ids.in_state(0)))? {
                patch.apply(patched.get_or_insert_with(|| Vec::clone(&self.original)));
                self.needs |= scalar.needs();

                return Ok(());
            }
        }

        self.put(at, Vnode::Leaf(scalar))
    }

    /// Puts an empty container at `at`, a list when `list`, otherwise an object, in place of the vnode there, if any.
    /// A container of that kind already in place is left as it is, with what it holds.
    pub(crate) fn ensure_container(&mut self, at: &VPath, list: bool) -> AdbResult<()> {
        let empty = Vnode::container(list);
        if self.read(|value| value.kind_at(at))? == Some(empty.kind()) {
            return Ok(());
        }

        self.put(at, empty)
    }

    /// Puts `vnode` at `at`, with all that it holds, in place of the vnode there, if any.
    /// It was built to stand there, so that no vnode of it is deeper than the database takes a value.
    pub(crate) fn replace(&mut self, at: &VPath, mut vnode: Tree) -> AdbResult<()> {
        match vnode.take_leaf() {
            Some(scalar) => self.put_scalar(at, scalar),
            None => self.edit(|value| value.graft(at, vnode)),
        }
    }

    /// Removes the vnode at `at`, with all that it holds, and returns whether there was one.
    pub(crate) fn remove(&mut self, at: &VPath) -> AdbResult<bool> {
        // Nothing at `at` leaves nothing to remove, for which the value need not be decoded.
        if !self.read(|value| value.exists_at(at))? {
            return Ok(false);
        }

        self.edit(|value| Ok(value.remove(at)))
    }

    /// Has the element of a list at `at`, if any, and those after it take one place further,
    /// and leave a `Null` leaf at `at`.
    pub(crate) fn make_room(&mut self, at: &VPath) -> AdbResult<()> {
        self.edit(|value| {
            value.make_room(at);

            Ok(())
        })
    }

    /// Puts `vnode`, which holds nothing, at `at`, in place of the vnode there, if any.
    fn put(&mut self, at: &VPath, vnode: Vnode) -> AdbResult<()> {
        self.edit(|value| value.put(at, value.reach(at), vnode))
    }

    /// Has `edit` change the value that the draft holds, once it is decoded.
    /// An edit that fails has changed nothing.
    fn edit<R>(&mut self, edit: impl FnOnce(&mut Tree) -> AdbResult<R>) -> AdbResult<R> {
        match &mut self.edited {
            Edited::Value(value) => edit(value),
            Edited::Entry(patched) => {
                let entry = patched.as_ref().unwrap_or(&self.original);
                let mut value = Tree::read(root(entry, self.depth)?)?;
                let answer = edit(&mut value)?;
                self.edited = Edited::Value(Box::new(value));

                Ok(answer)
            }
        }
    }

    /// What the draft has to write: nothing where its writes left the entry as it was.
    pub(super) fn into_change(self) -> AdbResult<Option<Change>> {
        let (edited, needs) = match self.edited {
            Edited::Entry(None) => return Ok(None),
            Edited::Entry(Some(patched)) => (patched, self.needs),
            Edited::Value(value) => {
                let blob = value.blob(self.layout)?;

                (with_payload(&self.original, &blob)?, blob.needs())
            }
        };

        Ok((edited != *self.original).then_some(Change {
            original: self.original,
            edited,
            needs,
        }))
    }
}
