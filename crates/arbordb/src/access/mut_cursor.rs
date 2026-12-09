//! A [`Writer`] that edits one stored file in place.
//!
//! Backs `WriteTxn::fetch_mut`.
//! It is a thin, stateless handle — a borrow of the transaction plus the file's access path —
//! so an `Arc` of it is `Send + Sync`.
//! Each operation reads the latest state of the file in the transaction, so sequential edits accumulate.
//!
//! A read navigates the file's entry in place, borrowed for its span, as a `get` does:
//! it decodes no more of the value than what it returns, so it costs the same whatever the size of the value.
//! A scalar overwrite that keeps the leaf's byte width is patched into the blob in place — no decode, no re-encode.
//! A structural change — adding or removing a vnode, or a width-changing scalar —
//! decodes the value, edits it, then re-encodes and rewrites the whole blob,
//! but one that would change nothing, a container already in place or a removal of nothing, writes nothing:
//! it reads, in place, what lies where it would write, and stops there.
//!
//! Its reads take the file through the a-node key `fetch_mut` resolved, as its in-place patches do,
//! until a relink or an ACL change in the transaction makes them walk the file's path again.
//! Under `permissions`, each read checks `Access` on the file, as each write checks `Modify` on it:
//! through a mutable accessor, a principal reads no more than a `load` would return it.
//! Under `entry-timestamps`, each read is recorded as an access of the file, as a `load` is,
//! and no write is, even a structural one that loads the value to rewrite it.

use super::{Reader, Writer};
use crate::{
    codec::ArchivedNode,
    data::Scalar,
    error::{AdbError, AdbResult},
    vnode::NodeKind,
    path::{APath, VPath},
    txn::WriteTxn,
    value::Value,
    AKey,
};

/// A read/write cursor over one file, reading it in place and rewriting it per operation.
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

    /// Hands `read` the vnode at `at` in the file's current value, navigated in place, or `None` if nothing is there,
    /// for a read through the accessor (a file that has vanished holds the empty default, a `Null` leaf).
    /// Under `permissions`, a principal that may not read the file is refused it;
    /// under `entry-timestamps`, the read is recorded as an access of the file.
    fn read<R>(&self, at: &VPath, read: impl FnOnce(Option<ArchivedNode<'_>>) -> AdbResult<R>) -> AdbResult<R> {
        self.txn
            .read_value_at(&self.apath, self.hint(), |root| read(root.navigate(at)?))
    }

    /// The file's current value, decoded for a structural write that edits it and writes it back whole,
    /// or `None` when `unchanged` finds, on the vnode at `at` navigated in place, that the write would change nothing:
    /// the value is then neither decoded nor written.
    /// A file that has vanished holds the empty default, a `Null` leaf, which the write starts again from.
    /// Checked as for a read, but recorded as no access of the file.
    fn value_to_rewrite(
        &self,
        at: &VPath,
        unchanged: impl FnOnce(Option<ArchivedNode<'_>>) -> AdbResult<bool>,
    ) -> AdbResult<Option<Value>> {
        self.txn.read_value_to_rewrite_at(&self.apath, self.hint(), |root| {
            if unchanged(root.navigate(at)?)? {
                return Ok(None);
            }

            Ok(Some(root.to_value()?))
        })
    }

    /// Re-encodes `value` and writes it back to the file.
    fn write(&self, value: &Value) -> AdbResult<()> {
        self.txn.store_value_at(&self.apath, value)
    }
}

impl Reader for MutCursor<'_> {
    fn scalar_at(&self, at: &VPath) -> AdbResult<Option<Scalar>> {
        self.read(at, |node| match node {
            Some(node) => node.scalar_if_leaf(),
            None => Ok(None),
        })
    }

    fn kind_at(&self, at: &VPath) -> AdbResult<Option<NodeKind>> {
        self.read(at, |node| node.map(|node| node.kind()).transpose())
    }

    fn len_at(&self, at: &VPath) -> AdbResult<usize> {
        self.read(at, |node| match node {
            Some(node) if node.kind()? == NodeKind::List => node.len(),
            Some(_) => Err(AdbError::CannotAccess(format!("'{at}' is not a list"))),
            None => Err(AdbError::PathNotFound(at.clone())),
        })
    }

    fn keys_at(&self, at: &VPath) -> AdbResult<Vec<String>> {
        self.read(at, |node| match node {
            Some(node) if node.kind()? == NodeKind::Object => node.object_keys(),
            Some(_) => Err(AdbError::CannotAccess(format!("'{at}' is not an object"))),
            None => Err(AdbError::PathNotFound(at.clone())),
        })
    }

    fn exists_at(&self, at: &VPath) -> AdbResult<bool> {
        self.read(at, |node| Ok(node.is_some()))
    }
}

impl Writer for MutCursor<'_> {
    fn put_scalar(&self, at: &VPath, scalar: Scalar) -> AdbResult<()> {
        self.txn.put_scalar_at(&self.apath, self.hint(), at, scalar)
    }

    fn ensure_container(&self, at: &VPath, list: bool) -> AdbResult<()> {
        let wanted = if list { NodeKind::List } else { NodeKind::Object };

        // A container of the wanted kind already in place is left as it is.
        let value = self.value_to_rewrite(at, |node| match node {
            Some(node) => Ok(node.kind()? == wanted),
            None => Ok(false),
        })?;

        let Some(mut value) = value else {
            return Ok(());
        };

        let empty = if list {
            Value::new_empty_list()
        } else {
            Value::new_empty_node()
        };

        value.set_value(at, empty);

        self.write(&value)
    }

    fn remove(&self, at: &VPath) -> AdbResult<bool> {
        // Nothing at `at` leaves nothing to remove.
        let Some(mut value) = self.value_to_rewrite(at, |node| Ok(node.is_none()))? else {
            return Ok(false);
        };

        let removed = value.remove_value(at);
        self.write(&value)?;

        Ok(removed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        data::{AIdentifiable, AMut},
        ArborDb,
    };

    use std::{collections::BTreeMap, sync::Arc};

    /// The paths each test reads at: on fields, on elements, past the ends, and through a vnode of the wrong kind.
    const PATHS: [&str; 19] = [
        "",
        "n",
        "s",
        "obj",
        "obj/a",
        "obj/b",
        "xs",
        "xs[0]",
        "xs[1]",
        "xs[1][1]",
        "xs[2]",
        "xs[2]/k",
        "xs[3]",
        "[0]",
        "n/x",
        "xs/k",
        "obj[0]",
        "missing",
        "missing/deeper",
    ];

    /// A mutable accessor that holds the cursor `fetch_mut` opened, for a test to read and write through it directly.
    struct Raw<'t> {
        /// The cursor.
        cursor: Arc<dyn Writer + 't>,
        /// The path the accessor was opened at, the root of the value.
        base:   VPath,
    }

    impl AIdentifiable for Raw<'_> {
        fn path(&self) -> &VPath {
            &self.base
        }
    }

    impl<'t> AMut<'t> for Raw<'t> {
        fn open(cursor: Arc<dyn Writer + 't>, base: VPath) -> Self {
            Self {
                cursor,
                base,
            }
        }
    }

    fn vp(s: &str) -> VPath {
        VPath::parse(s).unwrap()
    }

    fn leaf(n: i64) -> Value {
        Value::Leaf(Scalar::I64(n))
    }

    /// `{ n: 5, obj: { a: null }, s: "text", xs: [1, [2, 3], { k: 4 }] }`.
    fn sample() -> Value {
        Value::Node(BTreeMap::from([
            (String::from("n"), leaf(5)),
            (
                String::from("obj"),
                Value::Node(BTreeMap::from([(String::from("a"), Value::Leaf(Scalar::Null))])),
            ),
            (String::from("s"), Value::Leaf(Scalar::Str(String::from("text")))),
            (
                String::from("xs"),
                Value::List(vec![
                    leaf(1),
                    Value::List(vec![leaf(2), leaf(3)]),
                    Value::Node(BTreeMap::from([(String::from("k"), leaf(4))])),
                ]),
            ),
        ]))
    }

    /// The answers of every read at `at` in `value`, as the cursor gave them when it decoded the value whole:
    /// the reference its reads in place must match.
    fn decoded_reads(value: &Value, at: &VPath) -> Vec<String> {
        let node = value.subtree(at);

        let len = match node {
            Some(Value::List(list)) => Ok(list.len()),
            Some(_) => Err(AdbError::CannotAccess(format!("'{at}' is not a list"))),
            None => Err(AdbError::PathNotFound(at.clone())),
        };

        let keys = match node {
            Some(Value::Node(map)) => Ok(map.keys().cloned().collect::<Vec<_>>()),
            Some(_) => Err(AdbError::CannotAccess(format!("'{at}' is not an object"))),
            None => Err(AdbError::PathNotFound(at.clone())),
        };

        vec![
            format!("{:?}", node.and_then(|node| node.leaf().cloned())),
            format!("{:?}", node.map(Value::node_kind)),
            format!("{len:?}"),
            format!("{keys:?}"),
            format!("{:?}", node.is_some()),
        ]
    }

    /// The answers of every read at `at` through `cursor`.
    fn cursor_reads(cursor: &impl Reader, at: &VPath) -> Vec<String> {
        vec![
            format!("{:?}", cursor.scalar_at(at).unwrap()),
            format!("{:?}", cursor.kind_at(at).unwrap()),
            format!("{:?}", cursor.len_at(at)),
            format!("{:?}", cursor.keys_at(at)),
            format!("{:?}", cursor.exists_at(at).unwrap()),
        ]
    }

    /// Asserts that each read through `cursor`, at each of [`PATHS`], answers as `value` decoded whole does.
    #[track_caller]
    fn assert_reads_as(cursor: &impl Reader, value: &Value) {
        for path in PATHS {
            let at = vp(path);

            assert_eq!(
                cursor_reads(cursor, &at),
                decoded_reads(value, &at),
                "a read at '{path}'"
            );
        }
    }

    #[test]
    fn a_cursor_reads_a_value_in_place_as_it_reads_the_value_decoded_whole() {
        let db = ArborDb::create_in_memory().unwrap();
        let table = db.open_table("t").unwrap();
        {
            let w = table.write().unwrap();
            w.store_value("d/v", &sample()).unwrap();
            w.commit().unwrap();
        }

        let w = table.write().unwrap();
        let raw: Raw<'_> = w.fetch_mut("d/v").unwrap().unwrap();
        let cursor = &raw.cursor;
        let mut expected = sample();
        assert_reads_as(cursor, &expected);

        // Each edit is read back, whether it patches the entry in place, buffers a re-encoded one or writes it through.
        cursor.put_scalar(&vp("n"), Scalar::I64(6)).unwrap();
        expected.set_value("n", leaf(6));
        assert_reads_as(cursor, &expected);

        cursor
            .put_scalar(&vp("s"), Scalar::Str(String::from("a longer text")))
            .unwrap();
        expected.set_value("s", Value::Leaf(Scalar::Str(String::from("a longer text"))));
        assert_reads_as(cursor, &expected);

        // A structural write changes the value as it did when it decoded it first, whatever it finds in place:
        // a container of the wanted kind is kept, one of another kind replaced, a missing one created,
        // and only what is there is removed.
        cursor.ensure_container(&vp("xs[2]"), false).unwrap();
        cursor.ensure_container(&vp("xs[1]"), true).unwrap();
        assert_reads_as(cursor, &expected);

        cursor.ensure_container(&vp("obj/a"), true).unwrap();
        cursor.ensure_container(&vp("xs[2]/k"), false).unwrap();
        cursor.ensure_container(&vp("fresh/deep"), false).unwrap();
        expected.set_value("obj/a", Value::new_empty_list());
        expected.set_value("xs[2]/k", Value::new_empty_node());
        expected.set_value("fresh/deep", Value::new_empty_node());
        assert_reads_as(cursor, &expected);

        assert!(cursor.remove(&vp("xs[0]")).unwrap());
        assert!(!cursor.remove(&vp("missing")).unwrap());
        assert!(!cursor.remove(&vp("xs[5]")).unwrap());
        expected.remove_value("xs[0]");
        assert_reads_as(cursor, &expected);

        // What the cursor reads is what the transaction holds.
        assert_eq!(w.load_value("d/v").unwrap(), Some(expected));
    }

    #[test]
    fn a_cursor_reads_a_vanished_value_as_the_empty_default_and_refuses_a_directory() {
        let db = ArborDb::create_in_memory().unwrap();
        let table = db.open_table("t").unwrap();
        let w = table.write().unwrap();
        w.store_value("d/v", &sample()).unwrap();

        let raw: Raw<'_> = w.fetch_mut("d/v").unwrap().unwrap();
        let cursor = &raw.cursor;

        // A removed value reads as the empty default, a `Null` leaf, and removing anything from it writes nothing.
        assert!(w.rm("d/v").unwrap());
        assert_reads_as(cursor, &Value::default());
        assert!(!cursor.remove(&vp("n")).unwrap());
        assert!(!w.exists("d/v").unwrap());

        // A directory in its place holds no value to read, nor to change.
        w.mkdir("d/v").unwrap();
        let refused = |result: AdbResult<()>| match result {
            Err(AdbError::CannotAccess(message)) => message.contains("is a directory"),
            _ => false,
        };

        assert!(refused(cursor.scalar_at(&vp("n")).map(drop)));
        assert!(refused(cursor.kind_at(&vp("n")).map(drop)));
        assert!(refused(cursor.len_at(&vp("xs")).map(drop)));
        assert!(refused(cursor.keys_at(&VPath::root()).map(drop)));
        assert!(refused(cursor.exists_at(&vp("n")).map(drop)));
        assert!(refused(cursor.ensure_container(&vp("xs"), true)));
        assert!(refused(cursor.remove(&vp("n")).map(drop)));
    }
}
