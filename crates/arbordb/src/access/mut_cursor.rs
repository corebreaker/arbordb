//! A [`Writer`] that edits one stored file in place.
//!
//! Backs `WriteTxn::fetch_mut`.
//! It is a thin handle — a borrow of the transaction plus the file's access path —,
//! whose only state is the draft a value stored through it with `access::store` edits, behind a lock,
//! so an `Arc` of it is `Send + Sync`.
//! Each operation reads the latest state of the file in the transaction, so sequential edits accumulate.
//!
//! A read navigates the file's entry in place, borrowed for its span, as a `get` does:
//! it decodes no more of the value than what it returns, so it costs the same whatever the size of the value.
//! A scalar overwrite that keeps the leaf's byte width is patched into the blob in place — no decode, no re-encode.
//! A structural change — adding or removing a vnode, or a width-changing scalar —
//! decodes the value, edits it, then re-encodes and rewrites the whole blob,
//! but one that would change nothing writes nothing:
//! a container already in place, a vnode put in place of an equal one, a removal of nothing.
//! It reads, in place, what lies where it would write, and stops there.
//!
//! Its reads take the file through the a-node key `fetch_mut` resolved, as its in-place patches do,
//! until a relink or an ACL change in the transaction makes them walk the file's path again.
//! It works on whatever file the path then names: once none, every operation fails with `ValueNotFound`,
//! as `fetch_mut` answers `None` for a missing file, and no write recreates the file.
//! A write the value has no room for — through a leaf or a container of the other kind, or past the end of a list —
//! fails with `UnexpectedNode` or `IndexOutOfRange`, and writes nothing.
//! A read that needs a vnode of another kind than the one it finds fails with `UnexpectedNode` too,
//! as it does through the accessor of a snapshot (see [`unexpected`](super::unexpected())).
//! A write that a unique index refuses fails with `UniqueViolation`, and writes nothing either:
//! each operation is one mutation of the transaction, taken back whole.
//! So is an operation of a typed accessor that stores a value — `MapMut::insert`, `OptMut::set`, `SeqMut::push` —,
//! whatever the shape of the value: it hands the cursor the vnode the value stores,
//! with the write it asks for to vacate its place — the removal of a vnode,
//! or a `Null` leaf in place of an element of a list —, and the cursor puts the vnode there instead,
//! in the same write (see [`replacement`]).
//! So is a value stored through it with [`access::store`](super::store()), whatever the writes it takes:
//! the cursor opens a [`Draft`] of its file's entry first, then each of its writes edits the draft
//! as it would edit the file, and each of its reads reads the draft, recording no access of the file;
//! once the value is stored, it writes the draft in place of its file's entry, in one write (see [`store`](mod@store)).
//! [`AData::store`](crate::data::AData::store) through it, on its own, makes one write per vnode:
//! a unique index judges each, and a refusal takes back that one alone.
//!
//! Under `permissions`, each read checks `Access` on the file, as each write checks `Modify` on it:
//! through a mutable accessor, a principal reads no more than a `load` would return it.
//! Under `entry-timestamps`, each read is recorded as an access of the file, as a `load` is,
//! and no write is, even a structural one that loads the value to rewrite it.

use super::{
    meter::Meter,
    replacement,
    store::{self, Errand},
    unexpected::read_at,
    Reader,
    Writer,
};
use crate::{
    codec::ArchivedNode,
    data::Scalar,
    error::AdbResult,
    vnode::NodeKind,
    path::{APath, VPath},
    txn::{Draft, WriteTxn},
    value::Value,
    AKey,
};

use std::sync::{Mutex, MutexGuard, PoisonError};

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
    /// The draft of the file's entry that `access::store` opened, while it stores a value through this cursor:
    /// each read and each write of the cursor goes to it rather than to the transaction,
    /// until the store has it written in one write, or dropped (see [`Draft`]).
    draft: Mutex<Option<Draft>>,
    /// What the reads of the file's value have taken of its bytes.
    meter: Meter,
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
            draft: Mutex::new(None),
            meter: Meter::default(),
        }
    }

    /// The key hint this cursor passes on to a read or an in-place scalar patch,
    /// paired with the resolution epoch it is trusted against.
    fn hint(&self) -> Option<(AKey, u64)> {
        Some((self.akey, self.epoch))
    }

    /// The draft of the file's entry, while `access::store` stores a value through this cursor.
    /// The lock is held for one operation of the cursor alone, which runs no code but its own:
    /// one that panicked in it left the draft as whole as any operation does, and the draft is taken all the same.
    fn draft(&self) -> MutexGuard<'_, Option<Draft>> {
        self.draft.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Hands `read` the root vnode of the file's current value, to navigate in place, for a read through the accessor.
    /// Fails with [`ValueNotFound`](crate::AdbError::ValueNotFound) once no file is at the cursor's path.
    /// Under `permissions`, a principal that may not read the file is refused it;
    /// under `entry-timestamps`, the read is recorded as an access of the file.
    /// While a draft is open, it reads the draft, checked when it was opened, and records no access of the file.
    fn read<R>(&self, read: impl FnOnce(ArchivedNode<'_>) -> AdbResult<R>) -> AdbResult<R> {
        let read = |root: ArchivedNode<'_>| {
            self.meter.begin(root)?;

            read(root)
        };

        let draft = self.draft();
        if let Some(draft) = draft.as_ref() {
            return draft.read(read);
        }

        drop(draft);

        self.txn.read_value_at(&self.apath, self.hint(), read)
    }

    /// The file's current value, decoded for a structural write that edits it and writes it back whole,
    /// or `None` when `unchanged` finds, on the vnode at `at` navigated in place, that the write would change nothing:
    /// the value is then neither decoded nor written.
    /// Fails with [`ValueNotFound`](crate::AdbError::ValueNotFound) once no file is at the cursor's path:
    /// the write has nothing to start from. Checked as for a read, but recorded as no access of the file.
    /// While a draft is open, it reads the value the draft holds.
    fn value_to_rewrite(
        &self,
        at: &VPath,
        unchanged: impl FnOnce(Option<ArchivedNode<'_>>) -> AdbResult<bool>,
    ) -> AdbResult<Option<Value>> {
        let rewrite = |root: ArchivedNode<'_>| {
            if unchanged(root.navigate(at)?)? {
                return Ok(None);
            }

            Ok(Some(root.to_value()?))
        };

        let draft = self.draft();
        if let Some(draft) = draft.as_ref() {
            return draft.read(rewrite);
        }

        drop(draft);

        self.txn.read_value_to_rewrite_at(&self.apath, self.hint(), rewrite)
    }

    /// Re-encodes `value` and writes it back to the file, or into the draft while one is open.
    fn write(&self, value: &Value) -> AdbResult<()> {
        let mut draft = self.draft();
        if let Some(draft) = draft.as_mut() {
            return draft.write(value);
        }

        drop(draft);

        self.txn.store_value_at(&self.apath, value)
    }

    /// Sets `scalar` at `at` in the file's value, or in the draft while one is open,
    /// patched in place when it keeps the byte width of the leaf there.
    fn write_scalar(&self, at: &VPath, scalar: Scalar) -> AdbResult<()> {
        let mut draft = self.draft();
        if let Some(draft) = draft.as_mut() {
            return draft.put_scalar(&self.apath, at, &scalar);
        }

        drop(draft);

        self.txn.put_scalar_at(&self.apath, self.hint(), at, scalar)
    }

    /// Runs `errand`, which `access::store` sent this cursor, and answers whether it ran it.
    /// It opens a draft of the file's entry, checked as for a write but recorded as no access of the file,
    /// unless one is open already: the value stored then is part of the one that opened it, and the errand declined.
    /// It writes the draft in place of the file's entry, in one write, or drops it, and closes it.
    fn run(&self, errand: Errand) -> AdbResult<bool> {
        match errand {
            Errand::Open => {
                if self.draft().is_some() {
                    return Ok(false);
                }

                let opened = self.txn.open_draft_at(&self.apath, self.hint())?;
                *self.draft() = Some(opened);
            }
            Errand::Close => {
                let closed = self.draft().take();
                closed.map_or(Ok(()), |draft| self.txn.put_draft_at(&self.apath, self.hint(), draft))?;
            }
            Errand::Abort => drop(self.draft().take()),
        }

        Ok(true)
    }

    /// Puts `vnode` in place of the vnode at `at` in the file's value, or at `at` if none is there, in one write:
    /// a leaf as a scalar overwrite, patched in place when it keeps the byte width of the leaf it replaces,
    /// and a container by rewriting the value, unless the vnode at `at` holds it already, and then writes nothing.
    /// The vnode it replaces goes whole, but stays in its place: an element of a list keeps its index,
    /// and the elements after it theirs. A value with no room for it at `at` refuses it, and nothing is written.
    fn replace(&self, at: &VPath, vnode: Value) -> AdbResult<()> {
        let container = match vnode {
            Value::Leaf(scalar) => return self.write_scalar(at, scalar),
            container => container,
        };

        // A vnode that holds the container already is left as it is: rewriting the value would change nothing.
        let value = self.value_to_rewrite(at, |node| match node {
            Some(node) => node.holds(&container),
            None => Ok(false),
        })?;

        let Some(mut value) = value else {
            return Ok(());
        };

        value.try_set_value(at, container, self.txn.root_depth())?;

        self.write(&value)
    }
}

impl Reader for MutCursor<'_> {
    fn scalar_at(&self, at: &VPath) -> AdbResult<Option<Scalar>> {
        self.read(|root| match root.navigate(at)? {
            Some(node) => self.meter.scalar(node),
            None => Ok(None),
        })
    }

    fn kind_at(&self, at: &VPath) -> AdbResult<Option<NodeKind>> {
        self.read(|root| root.navigate(at)?.map(|node| node.kind()).transpose())
    }

    fn len_at(&self, at: &VPath) -> AdbResult<usize> {
        self.read(|root| read_at(root, at, NodeKind::List, |node| node.len_if_list()))
    }

    fn keys_at(&self, at: &VPath) -> AdbResult<Vec<String>> {
        self.read(|root| {
            let keys = read_at(root, at, NodeKind::Object, |node| node.keys_if_object())?;

            Ok(self.meter.names(keys))
        })
    }

    fn exists_at(&self, at: &VPath) -> AdbResult<bool> {
        // `access::store` sends its errands on this read: to open a draft of the file's entry, then to write it.
        if store::serve(self, |errand| self.run(errand))? {
            return Ok(true);
        }

        // The read that carries an errand for a writer that wraps this cursor, passed on to it, carries nothing more:
        // it is answered reading nothing, so that it checks no right, and records no access, of the file.
        if at.is_root() && store::passed_on(self) {
            return Ok(true);
        }

        self.read(|root| Ok(root.navigate(at)?.is_some()))
    }

    fn leaf_at(&self, at: &VPath) -> AdbResult<Scalar> {
        self.read(|root| {
            let leaf = read_at(root, at, NodeKind::Leaf, |node| node.leaf())?;

            self.meter.decode(leaf)
        })
    }

    fn max_depth(&self) -> u32 {
        self.txn.root_depth().left()
    }
}

impl Writer for MutCursor<'_> {
    fn put_scalar(&self, at: &VPath, scalar: Scalar) -> AdbResult<()> {
        // An accessor operation that stores a value at an element of a list hands the vnode it stores,
        // with the `Null` leaf it asks for in the element's place: the vnode takes its place, in the same write.
        if let Some(vnode) = replacement::take(self) {
            return self.replace(at, vnode);
        }

        self.write_scalar(at, scalar)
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

        // A value with no room for a container at `at` refuses it, rather than be written back unchanged.
        value.try_set_value(at, empty, self.txn.root_depth())?;

        self.write(&value)
    }

    fn remove(&self, at: &VPath) -> AdbResult<bool> {
        // An accessor operation that stores a value anywhere but at an element of a list hands the vnode it stores,
        // with the removal it asks for: the vnode takes the place of the one removed, in the same write.
        if let Some(vnode) = replacement::take(self) {
            self.replace(at, vnode)?;

            return Ok(true);
        }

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
        access::store,
        codec::Depth,
        data::{AData, AIdentifiable, AMut, Map, MapMut},
        error::AdbError,
        ArborDb,
    };

    use std::{assert_matches, cell::RefCell, collections::BTreeMap, sync::Arc};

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

    /// The error of a read at `at` in `value` that needs a vnode of the kind `needed`, and finds none:
    /// it names the vnode there, or the one on the way by which a write at `at` would be refused, if one stands there.
    fn refusal(value: &Value, at: &VPath, needed: NodeKind) -> AdbError {
        if let Some(node) = value.subtree(at) {
            return AdbError::UnexpectedNode {
                path:     at.clone(),
                expected: needed.as_str(),
                found:    node.node_kind().as_str(),
            };
        }

        match value.clone().try_set_value(at, leaf(0), Depth::default()) {
            Err(
                error @ AdbError::UnexpectedNode {
                    ..
                },
            ) => error,
            _ => AdbError::PathNotFound(at.clone()),
        }
    }

    /// The answers of every read at `at` in `value`, as the cursor gives them if it decodes the value whole:
    /// the reference its reads in place must match.
    fn decoded_reads(value: &Value, at: &VPath) -> Vec<String> {
        let node = value.subtree(at);

        let scalar = match node {
            Some(Value::Leaf(scalar)) => Ok(scalar),
            _ => Err(refusal(value, at, NodeKind::Leaf)),
        };

        let len = match node {
            Some(Value::List(list)) => Ok(list.len()),
            _ => Err(refusal(value, at, NodeKind::List)),
        };

        let keys = match node {
            Some(Value::Node(map)) => Ok(map.keys().cloned().collect::<Vec<_>>()),
            _ => Err(refusal(value, at, NodeKind::Object)),
        };

        vec![
            format!("{:?}", node.and_then(|node| node.leaf().cloned())),
            format!("{:?}", node.map(Value::node_kind)),
            format!("{scalar:?}"),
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
            format!("{:?}", cursor.leaf_at(at)),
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

    /// Asserts that every operation through `cursor` — each read and each write, at each of [`PATHS`] — fails
    /// with an error `refused` accepts.
    fn assert_refused(cursor: &impl Writer, refused: impl Fn(&AdbError) -> bool) {
        for path in PATHS {
            let at = vp(path);
            let results = [
                ("scalar_at", cursor.scalar_at(&at).map(drop)),
                ("kind_at", cursor.kind_at(&at).map(drop)),
                ("leaf_at", cursor.leaf_at(&at).map(drop)),
                ("len_at", cursor.len_at(&at).map(drop)),
                ("keys_at", cursor.keys_at(&at).map(drop)),
                ("exists_at", cursor.exists_at(&at).map(drop)),
                ("put_scalar", cursor.put_scalar(&at, Scalar::I64(1))),
                ("ensure_container (list)", cursor.ensure_container(&at, true)),
                ("ensure_container (object)", cursor.ensure_container(&at, false)),
                ("remove", cursor.remove(&at).map(drop)),
            ];

            for (operation, result) in results {
                match result {
                    Err(error) if refused(&error) => {}
                    other => panic!("{operation} at '{path}': {other:?}"),
                }
            }
        }
    }

    #[test]
    fn a_cursor_refuses_every_operation_once_no_file_is_at_its_path_and_on_a_directory() {
        let db = ArborDb::create_in_memory().unwrap();
        let table = db.open_table("t").unwrap();
        let w = table.write().unwrap();
        w.store_value("d/v", &sample()).unwrap();

        let raw: Raw<'_> = w.fetch_mut("d/v").unwrap().unwrap();
        let cursor = &raw.cursor;

        // A removed value has nothing to read, nor to change, and no write recreates it.
        assert!(w.rm("d/v").unwrap());
        assert_refused(
            cursor,
            |error| matches!(error, AdbError::ValueNotFound(path) if path.to_string() == "d/v"),
        );
        assert!(!w.exists("d/v").unwrap());

        // A directory in its place holds no value to read, nor to change: what it holds stays there.
        w.store_value("d/v/inner", &leaf(1)).unwrap();
        assert_refused(
            cursor,
            |error| matches!(error, AdbError::CannotAccess(message) if message.contains("is a directory")),
        );
        assert_eq!(w.load_value("d/v/inner").unwrap(), Some(leaf(1)));
    }

    #[test]
    fn a_cursor_writes_no_vnode_deeper_than_the_database_takes_a_value() {
        for max in [1, 128, 200] {
            let db = ArborDb::builder().max_depth(max).create_in_memory().unwrap();
            let table = db.open_table("t").unwrap();
            let w = table.write().unwrap();
            w.store_value("v", &Value::new_empty_node()).unwrap();

            let raw: Raw<'_> = w.fetch_mut("v").unwrap().unwrap();
            let cursor = &raw.cursor;
            assert_eq!(cursor.max_depth(), max);

            let below = |steps: u32| (0..steps).fold(VPath::root(), |at, _| at.child_name("k"));

            cursor.ensure_container(&below(max), false).unwrap();
            assert_eq!(cursor.kind_at(&below(max)).unwrap(), Some(NodeKind::Object));
            let stored = w.load_value("v").unwrap();

            for refused in [
                cursor.put_scalar(&below(max + 1), Scalar::Null),
                cursor.ensure_container(&below(max + 1), true),
            ] {
                assert_matches!(refused, Err(AdbError::TooDeep { max_depth }) if max_depth == max);
            }

            assert_eq!(w.load_value("v").unwrap(), stored);
            cursor
                .put_scalar(&below(max - 1).child_name("other"), Scalar::Null)
                .unwrap();
        }
    }

    #[test]
    fn a_cursor_refuses_a_write_its_value_has_no_room_for_and_changes_nothing() {
        let db = ArborDb::create_in_memory().unwrap();
        let table = db.open_table("t").unwrap();
        let w = table.write().unwrap();
        w.store_value("d/v", &sample()).unwrap();

        let raw: Raw<'_> = w.fetch_mut("d/v").unwrap().unwrap();
        let cursor = &raw.cursor;

        // Through a leaf or a container of the other kind, or past the end of a list, a write is refused
        // as setting the value decoded whole would be: a scalar as well as a container.
        let unplaceable = [
            "n/x", "s[0]", "obj[0]", "obj/a/b", "xs/k", "xs[1]/k", "xs[2][0]", "xs[4]", "xs[1][3]", "fresh[1]",
        ];

        for path in unplaceable {
            let at = vp(path);
            let refusal = sample()
                .try_set_value(&at, leaf(0), Depth::default())
                .unwrap_err()
                .to_string();

            assert_eq!(cursor.put_scalar(&at, Scalar::I64(0)).unwrap_err().to_string(), refusal);
            assert_eq!(cursor.ensure_container(&at, true).unwrap_err().to_string(), refusal);
            assert_eq!(cursor.ensure_container(&at, false).unwrap_err().to_string(), refusal);
        }

        assert_eq!(w.load_value("d/v").unwrap(), Some(sample()));

        // A scalar stored in the value's place holds no field: a write below its root is refused,
        // while one at its root still replaces it.
        w.store_value("d/v", &leaf(9)).unwrap();
        for (path, refusal) in [
            ("n", "unexpected vnode at '': expected object, found leaf"),
            ("[0]", "unexpected vnode at '': expected list, found leaf"),
        ] {
            let at = vp(path);

            assert_eq!(cursor.put_scalar(&at, Scalar::I64(0)).unwrap_err().to_string(), refusal);
            assert_eq!(cursor.ensure_container(&at, false).unwrap_err().to_string(), refusal);
        }

        assert_eq!(w.load_value("d/v").unwrap(), Some(leaf(9)));

        cursor.put_scalar(&VPath::root(), Scalar::I64(10)).unwrap();
        assert_eq!(w.load_value("d/v").unwrap(), Some(leaf(10)));
    }

    /// One operation through a writer, and what it answered.
    type Operation = fn(&dyn Writer) -> AdbResult<String>;

    /// Operations of every kind on [`sample`]: scalars patched in place or re-encoded, containers created,
    /// kept or replaced, removals, writes the value has no room for, and reads, some of which fail.
    const OPERATIONS: [Operation; 25] = [
        |w| w.put_scalar(&vp("n"), Scalar::I64(6)).map(|()| String::new()),
        |w| {
            w.put_scalar(&vp("s"), Scalar::Str(String::from("a longer text")))
                .map(|()| String::new())
        },
        |w| w.scalar_at(&vp("s")).map(|scalar| format!("{scalar:?}")),
        |w| w.put_scalar(&vp("obj"), Scalar::I64(7)).map(|()| String::new()),
        |w| w.put_scalar(&vp("xs[3]"), Scalar::I64(8)).map(|()| String::new()),
        |w| w.put_scalar(&vp("n/x"), Scalar::I64(9)).map(|()| String::new()),
        |w| w.put_scalar(&vp("xs[9]"), Scalar::I64(9)).map(|()| String::new()),
        |w| w.ensure_container(&vp("xs"), true).map(|()| String::new()),
        |w| w.ensure_container(&vp("xs[1]"), false).map(|()| String::new()),
        |w| w.ensure_container(&vp("fresh/deep"), true).map(|()| String::new()),
        |w| w.ensure_container(&vp("s/b"), true).map(|()| String::new()),
        |w| w.kind_at(&vp("xs[1]")).map(|kind| format!("{kind:?}")),
        |w| w.remove(&vp("xs[0]")).map(|removed| removed.to_string()),
        |w| w.remove(&vp("missing")).map(|removed| removed.to_string()),
        |w| w.len_at(&vp("xs")).map(|len| len.to_string()),
        |w| w.len_at(&vp("n")).map(|len| len.to_string()),
        |w| w.keys_at(&VPath::root()).map(|keys| keys.join(",")),
        |w| w.keys_at(&vp("missing")).map(|keys| keys.join(",")),
        |w| w.leaf_at(&vp("n")).map(|scalar| format!("{scalar:?}")),
        |w| w.leaf_at(&vp("xs")).map(|scalar| format!("{scalar:?}")),
        |w| w.leaf_at(&vp("n/x")).map(|scalar| format!("{scalar:?}")),
        |w| w.exists_at(&VPath::root()).map(|exists| exists.to_string()),
        |w| w.exists_at(&vp("xs[5]")).map(|exists| exists.to_string()),
        |w| w.remove(&vp("fresh")).map(|removed| removed.to_string()),
        |w| w.put_scalar(&vp("xs[0]"), Scalar::Bool(true)).map(|()| String::new()),
    ];

    /// A value whose `store` runs [`OPERATIONS`] through its writer, and records what each answered.
    struct Script {
        /// What each operation answered, its error included.
        answers: RefCell<Vec<String>>,
    }

    impl AData for Script {
        type Mut<'t> = MapMut<'t, i64>;
        type Ref<'t> = Map<'t, i64>;

        fn store<W: Writer>(&self, writer: &W, _: &VPath) -> AdbResult<()> {
            self.answers.borrow_mut().extend(run(writer));

            Ok(())
        }

        fn load<R: Reader>(_: &R, _: &VPath) -> AdbResult<Self> {
            unreachable!("only stored")
        }
    }

    /// What each of [`OPERATIONS`] answers through `writer`, run in turn.
    fn run(writer: &dyn Writer) -> Vec<String> {
        OPERATIONS
            .iter()
            .map(|operation| format!("{:?}", operation(writer).map_err(|error| error.to_string())))
            .collect()
    }

    #[test]
    fn a_cursor_with_a_draft_open_answers_and_writes_as_it_does_on_the_file() {
        let db = ArborDb::create_in_memory().unwrap();
        let table = db.open_table("t").unwrap();
        let w = table.write().unwrap();
        w.store_value("d/direct", &sample()).unwrap();
        w.store_value("d/drafted", &sample()).unwrap();

        // Each operation straight through a cursor, then through one with a draft open, which `access::store` opens.
        let direct: Raw<'_> = w.fetch_mut("d/direct").unwrap().unwrap();
        let answers = run(&*direct.cursor);

        let drafted: Raw<'_> = w.fetch_mut("d/drafted").unwrap().unwrap();
        let script = Script {
            answers: RefCell::new(Vec::new()),
        };

        store(&drafted.cursor, &VPath::root(), &script).unwrap();

        // Each answers alike, and the draft, written in one write, leaves the value the operations left in the file.
        assert_eq!(script.answers.into_inner(), answers);
        assert_eq!(w.load_value("d/drafted").unwrap(), w.load_value("d/direct").unwrap());
        assert_ne!(w.load_value("d/drafted").unwrap(), Some(sample()));
    }
}
