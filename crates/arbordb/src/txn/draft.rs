//! [`Draft`] — the entry of a file that [`access::store`](crate::access::store()) stores a value into,
//! edited in memory, so that the writes the value takes make one write of the file.
//!
//! `access::store` stores a value through the cursor of `WriteTxn::fetch_mut` as `AData::store` does,
//! one write at a time, but the cursor makes none of those writes in the transaction.
//! It takes a copy of its file's entry first ([`WriteTxn::open_draft_at`](super::WriteTxn::open_draft_at)),
//! checked as for a write; then each of its writes edits the copy as it would edit the file —
//! a scalar that keeps the byte width of the leaf there is patched in place,
//! any other write decodes the value, edits it and re-encodes it —,
//! and each of its reads reads the copy, which holds what the writes before it put there.
//! Once the value is stored, the cursor writes the copy in place of the file's entry,
//! in one mutation of the transaction ([`WriteTxn::put_draft_at`](super::WriteTxn::put_draft_at)):
//! a unique index judges the value it lands, never a state it goes through,
//! and a refusal, or any failure, takes it back whole. A store that fails drops the copy, written nowhere,
//! and one whose writes left the copy as it was writes nothing.

use super::context::table::set_scalar_in;
use crate::{
    codec::{encode, ArchivedNode, ArchivedValue, Depth},
    data::Scalar,
    engine::{entry_split, file_entry},
    error::AdbResult,
    path::{APath, VPath},
    value::Value,
};

use std::sync::Arc;

/// A copy of the entry of a file, which the writes of a value stored into it edit in memory.
///
/// It copies no more than a write of the file would: the entry it is taken from is shared with the transaction's
/// write-back cache when the file is buffered there, and copied out of the engine's page otherwise;
/// the first write that patches it in place copies it, as a scalar write of the file does,
/// and a write that re-encodes the value replaces it.
pub(crate) struct Draft {
    /// The entry of the file when the draft was taken.
    original: Arc<Vec<u8>>,
    /// The entry as the writes of the store left it, once one wrote it.
    edited:   Option<Vec<u8>>,
    /// Where the root of the value stands, and so how deep a read or a write goes into it.
    depth:    Depth,
}

impl Draft {
    /// A draft of `entry`, the entry of a file, the root of whose value stands at `depth`.
    pub(super) fn new(entry: Arc<Vec<u8>>, depth: Depth) -> Self {
        Self {
            original: entry,
            edited: None,
            depth,
        }
    }

    /// Hands `read` the root vnode of the value the draft holds, navigated in place.
    pub(crate) fn read<R>(&self, read: impl FnOnce(ArchivedNode<'_>) -> AdbResult<R>) -> AdbResult<R> {
        let entry = self.edited.as_deref().unwrap_or(self.original.as_slice());
        let (_, payload) = entry_split(entry)?;

        read(ArchivedValue::new(payload, self.depth)?.root())
    }

    /// Replaces the value the draft holds with `value`, encoded.
    /// One nested deeper than the database takes is refused, and the value the draft holds is left as it was.
    pub(crate) fn write(&mut self, value: &Value) -> AdbResult<()> {
        self.edited = Some(file_entry(&encode(value, self.depth)?));

        Ok(())
    }

    /// Sets `scalar` at `at` in the value the draft holds, the value of the file at `path`:
    /// patched in place when it keeps the byte width of the leaf there, otherwise decoded, set and re-encoded.
    /// A value with no room for the scalar at `at` refuses it, and the value the draft holds is left as it was.
    pub(crate) fn put_scalar(&mut self, path: &APath, at: &VPath, scalar: &Scalar) -> AdbResult<()> {
        let original = &self.original;
        let edited = self.edited.get_or_insert_with(|| Vec::clone(original));

        set_scalar_in(edited, path, at, scalar, self.depth)
    }

    /// The entry the draft was taken from, and the one its writes left in its place, unless they left it as it was.
    pub(super) fn into_change(self) -> Option<(Arc<Vec<u8>>, Vec<u8>)> {
        let edited = self.edited?;

        (edited != *self.original).then_some((self.original, edited))
    }
}
