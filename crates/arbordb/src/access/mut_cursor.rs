//! A [`Writer`] that edits one stored file in place.
//!
//! Backs `WriteTxn::fetch_mut`. It is a thin, stateless handle — a borrow of the
//! transaction plus the file's access path — so an `Arc` of it is `Send + Sync`.
//! A scalar overwrite that keeps the leaf's byte width is patched into the blob in
//! place — no decode, no re-encode; a structural change (adding or removing a vnode,
//! or a width-changing scalar) still re-encodes and rewrites the whole blob. Reads
//! and structural edits load the current value; sequential edits accumulate because
//! each reads the latest committed-in-txn state.
//!
//! Its reads take the file through the a-node key `fetch_mut` resolved, as its in-place patches do,
//! until a relink or an ACL change in the transaction makes them walk the file's path again.
//! Under `permissions`, each read checks `Access` on the file, as each write checks `Modify` on it:
//! through a mutable accessor, a principal reads no more than a `load` would return it.
//! Under `entry-timestamps`, each read is recorded as an access of the file, as a `load` is,
//! and no write is, even a structural one that loads the value to rewrite it.

use super::{Reader, Writer};
use crate::{
    data::Scalar,
    error::{AdbError, AdbResult},
    vnode::NodeKind,
    path::{APath, VPath},
    txn::WriteTxn,
    value::Value,
    AKey,
};

/// A read/write cursor over one file, reloading and rewriting it per operation.
pub(crate) struct MutCursor<'t> {
    /// The transaction whose staged state is edited.
    txn:   &'t WriteTxn,
    /// The access path of the file this cursor operates on.
    apath: APath,
    /// The a-node key `fetch_mut` resolved for `apath`:
    /// a hint that lets a read or an in-place scalar patch skip re-walking the directory tree,
    /// and under `permissions` re-checking it.
    /// Passed on only while the transaction's resolution epoch still matches [`epoch`](Self::epoch),
    /// so a path removed, relinked or closed by an ACL change since falls back to a fresh resolve.
    akey:  AKey,
    /// The transaction's resolution epoch when this cursor was opened.
    /// A read or an in-place scalar patch is passed the key hint only while the transaction's epoch still matches it:
    /// an interleaved `mv`/`rm`/`store` or ACL change bumps the epoch,
    /// so the read or the write re-resolves `apath` afresh instead of trusting a hint the relink may have repointed,
    /// or the ACL change closed.
    epoch: u64,
}

impl<'t> MutCursor<'t> {
    /// Opens a cursor over the file at `apath`, whose a-node `fetch_mut` resolved to
    /// `akey` at resolution epoch `epoch`.
    pub(crate) fn open(txn: &'t WriteTxn, apath: APath, akey: AKey, epoch: u64) -> Self {
        Self {
            txn,
            apath,
            akey,
            epoch,
        }
    }

    /// The key hint this cursor passes on to a read or an in-place scalar patch,
    /// paired with the resolution epoch it is trusted against.
    fn hint(&self) -> Option<(AKey, u64)> {
        Some((self.akey, self.epoch))
    }

    /// The file's current value, for a read through the accessor (an empty default if it has vanished).
    /// Under `permissions`, a principal that may not read the file is refused it;
    /// under `entry-timestamps`, the read is recorded as an access of the file.
    fn value(&self) -> AdbResult<Value> {
        Ok(self.txn.load_value_at(&self.apath, self.hint())?.unwrap_or_default())
    }

    /// The file's current value, for a structural write that edits it and writes it back whole
    /// (an empty default if it has vanished): checked as for a read, but recorded as no access of the file.
    fn value_to_rewrite(&self) -> AdbResult<Value> {
        let value = self.txn.load_value_to_rewrite_at(&self.apath, self.hint())?;

        Ok(value.unwrap_or_default())
    }

    /// Re-encodes `value` and writes it back to the file.
    fn write(&self, value: &Value) -> AdbResult<()> {
        self.txn.store_value_at(&self.apath, value)
    }
}

impl Reader for MutCursor<'_> {
    fn scalar_at(&self, at: &VPath) -> AdbResult<Option<Scalar>> {
        Ok(self.value()?.subtree(at).and_then(|node| node.leaf().cloned()))
    }

    fn kind_at(&self, at: &VPath) -> AdbResult<Option<NodeKind>> {
        Ok(self.value()?.subtree(at).map(Value::node_kind))
    }

    fn len_at(&self, at: &VPath) -> AdbResult<usize> {
        match self.value()?.subtree(at) {
            Some(Value::List(list)) => Ok(list.len()),
            Some(_) => Err(AdbError::CannotAccess(format!("'{at}' is not a list"))),
            None => Err(AdbError::PathNotFound(at.clone())),
        }
    }

    fn keys_at(&self, at: &VPath) -> AdbResult<Vec<String>> {
        match self.value()?.subtree(at) {
            Some(Value::Node(map)) => Ok(map.keys().cloned().collect()),
            Some(_) => Err(AdbError::CannotAccess(format!("'{at}' is not an object"))),
            None => Err(AdbError::PathNotFound(at.clone())),
        }
    }

    fn exists_at(&self, at: &VPath) -> AdbResult<bool> {
        Ok(self.value()?.subtree(at).is_some())
    }
}

impl Writer for MutCursor<'_> {
    fn put_scalar(&self, at: &VPath, scalar: Scalar) -> AdbResult<()> {
        self.txn.put_scalar_at(&self.apath, self.hint(), at, scalar)
    }

    fn ensure_container(&self, at: &VPath, list: bool) -> AdbResult<()> {
        let mut value = self.value_to_rewrite()?;
        let matches = match value.subtree(at) {
            Some(Value::List(_)) => list,
            Some(Value::Node(_)) => !list,
            _ => false,
        };

        if !matches {
            let empty = if list {
                Value::new_empty_list()
            } else {
                Value::new_empty_node()
            };

            value.set_value(at, empty);
        }

        self.write(&value)
    }

    fn remove(&self, at: &VPath) -> AdbResult<bool> {
        let mut value = self.value_to_rewrite()?;
        let removed = value.remove_value(at);
        self.write(&value)?;

        Ok(removed)
    }
}
