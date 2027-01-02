//! A [`Writer`] that edits one stored file in place.
//!
//! Backs `WriteTxn::fetch_mut`.
//! It is a thin handle — a borrow of the transaction plus the file's access path —,
//! which holds nothing of the file but the draft that a value stored through it with `access::store` edits,
//! behind a lock, so an `Arc` of it is `Send + Sync`.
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
//! So is an operation of a typed accessor that stores a value —
//! `MapMut::insert`, `OptMut::set`, `DocumentMut::set`, `TaggedMut::set`, `SeqMut::push` —,
//! whatever the shape of the value: it hands the cursor the vnode the value stores,
//! with the write it asks for to vacate its place — the removal of a vnode,
//! or a `Null` leaf in place of an element of a list —, and the cursor puts the vnode there instead,
//! in the same write (see [`replacement`]).
//! So is a value stored through it with [`access::store`](super::store()), whatever the writes it takes:
//! the cursor opens a [`Draft`] of its file's entry first, then each of its writes edits the draft
//! as it would edit the file, and each of its reads reads the draft, recording no access of the file;
//! once the value is stored, it writes the draft in place of its file's entry, in one write (see [`store`](mod@store)).
//! So is an operation that takes several writes, as `IntervalMut::set`, one for each bound of a range,
//! or `SetMut::insert`, which looks in the draft for what to write.
//! One that reads many vnodes, as `SetMut::contains` or `IntervalMut::get`, reads them in a draft too,
//! where that takes less time than to read each in place.
//! [`AData::store`](crate::data::AData::store) through it, on its own, makes one write per vnode:
//! a unique index judges each, and a refusal takes back that one alone.
//!
//! Under `permissions`, each read checks `Access` on the file, as each write checks `Modify` on it:
//! through a mutable accessor, a principal reads no more than a `load` would return it.
//! Under `entry-timestamps`, each read is recorded as an access of the file, as a `load` is,
//! and no write is, even a structural one that loads the value to rewrite it.

use std::sync::{Mutex, MutexGuard, PoisonError};

use super::{
    meter::Meter,
    replacement,
    store::{self, Errand},
    InPlace,
    Reader,
    Tree,
    Vnode,
    Writer,
};
use crate::{
    codec::ArchivedNode,
    data::Scalar,
    error::AdbResult,
    vnode::NodeKind,
    path::{APath, TreeIds, VPath},
    txn::{Draft, WriteTxn},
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
    /// The draft of the file's entry that `access::store` opened, while it stores a value through this cursor:
    /// each read and each write of the cursor goes to it rather than to the transaction,
    /// until the store has it written in one write, or dropped (see [`Draft`]).
    draft: Mutex<Option<Draft>>,
    /// What the reads of the file's value have taken of its bytes.
    meter: Meter,
    /// What the paths remember the vnodes of the file's value by, until the next mutation of the transaction.
    ids:   TreeIds,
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
            ids: TreeIds::default(),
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

    /// Hands `read` a reader of the file's current value, in place, for a read through the accessor.
    /// Fails with [`ValueNotFound`](crate::AdbError::ValueNotFound) once no file is at the cursor's path.
    /// Under `permissions`, a principal that may not read the file is refused it;
    /// under `entry-timestamps`, the read is recorded as an access of the file.
    /// While a draft is open, it reads the draft, checked when it was opened, and records no access of the file.
    fn read<R>(&self, read: impl FnOnce(&dyn Reader) -> AdbResult<R>) -> AdbResult<R> {
        if let Some(draft) = self.draft().as_ref() {
            return draft.read(read);
        }

        self.txn.read_value_at(&self.apath, self.hint(), |root| {
            // The next mutation of the transaction may change the file, or put another one at the cursor's path.
            let tree = self.ids.in_state(self.txn.mutations());

            read(&InPlace::begin(root, &self.meter, tree)?)
        })
    }

    /// The file's current value, decoded for a structural write that edits it and writes it back whole,
    /// or `None` when `unchanged` finds, on the vnode at `at` navigated in place, that the write would change nothing:
    /// the value is then neither decoded nor written.
    /// Fails with [`ValueNotFound`](crate::AdbError::ValueNotFound) once no file is at the cursor's path:
    /// the write has nothing to start from. Checked as for a read, but recorded as no access of the file.
    fn value_to_rewrite(
        &self,
        at: &VPath,
        unchanged: impl FnOnce(Option<ArchivedNode<'_>>) -> AdbResult<bool>,
    ) -> AdbResult<Option<Tree>> {
        self.txn.read_value_to_rewrite_at(&self.apath, self.hint(), |root| {
            if unchanged(root.navigate(at)?)? {
                return Ok(None);
            }

            Tree::read(root).map(Some)
        })
    }

    /// Re-encodes `value` and writes it back to the file.
    fn write(&self, value: &Tree) -> AdbResult<()> {
        self.txn
            .store_blob_at(&self.apath, &value.blob(self.txn.value_layout())?)
    }

    /// Sets `scalar` at `at` in the file's value, or in the draft while one is open,
    /// patched in place when it keeps the byte width of the leaf there.
    fn write_scalar(&self, at: &VPath, scalar: Scalar) -> AdbResult<()> {
        if let Some(draft) = self.draft().as_mut() {
            return draft.put_scalar(at, scalar);
        }

        self.txn.put_scalar_at(&self.apath, self.hint(), at, scalar)
    }

    /// Opens the draft of the file's entry that `take` takes, if any, and answers whether it did.
    /// Where one is open already, `take` is not asked: the value stored then is part of the one that opened it.
    fn open_draft(&self, take: impl FnOnce() -> AdbResult<Option<Draft>>) -> AdbResult<bool> {
        if self.draft().is_some() {
            return Ok(false);
        }

        let taken = take()?;
        let opened = taken.is_some();
        *self.draft() = taken;

        Ok(opened)
    }

    /// Runs `errand`, which `access::store` sent this cursor, and answers whether it ran it.
    /// It opens a draft of the file's entry, checked as for a write, or as for a read,
    /// but recorded as no access of the file, unless the draft is to be read alone.
    /// It declines to where one is open already, or where the entry is larger than the reads are worth.
    /// It makes room for an element in that draft, and declines to where none is open.
    /// It writes the draft in place of the file's entry, in one write, or drops it, and closes it.
    fn run(&self, errand: Errand) -> AdbResult<bool> {
        match errand {
            Errand::Open => {
                return self.open_draft(|| self.txn.open_draft_at(&self.apath, self.hint()).map(Some));
            }
            Errand::OpenToSearch => {
                return self.open_draft(|| self.txn.open_draft_to_search_at(&self.apath, self.hint()).map(Some));
            }
            Errand::OpenToRead(most) => {
                return self.open_draft(|| self.txn.open_draft_to_read_at(&self.apath, self.hint(), most));
            }
            Errand::MakeRoom(at) => match self.draft().as_mut() {
                Some(draft) => draft.make_room(&at)?,
                None => return Ok(false),
            },
            Errand::Close => {
                let closed = self.draft().take();
                closed.map_or(Ok(()), |draft| self.txn.put_draft_at(&self.apath, self.hint(), draft))?;
            }
            Errand::Abort => drop(self.draft().take()),
        }

        Ok(true)
    }

    /// Puts `vnode`, with all that it holds, in place of the vnode at `at` in the file's value,
    /// or at `at` if none is there, in one write:
    /// a leaf as a scalar overwrite, patched in place when it keeps the byte width of the leaf it replaces,
    /// and a container by rewriting the value, unless the vnode at `at` holds it already, and then writes nothing.
    /// The vnode it replaces goes whole, but stays in its place: an element of a list keeps its index,
    /// and the elements after it theirs. A value with no room for it at `at` refuses it, and nothing is written.
    /// While a draft is open, the vnode goes into it.
    fn replace(&self, at: &VPath, mut vnode: Tree) -> AdbResult<()> {
        if let Some(draft) = self.draft().as_mut() {
            return draft.replace(at, vnode);
        }

        if let Some(scalar) = vnode.take_leaf() {
            return self.write_scalar(at, scalar);
        }

        // A vnode that holds the container already is left as it is: rewriting the value would change nothing.
        let value = self.value_to_rewrite(at, |node| match node {
            Some(node) => vnode.is_held_by(node),
            None => Ok(false),
        })?;

        let Some(mut value) = value else {
            return Ok(());
        };

        value.graft(at, vnode)?;

        self.write(&value)
    }
}

impl Reader for MutCursor<'_> {
    fn scalar_at(&self, at: &VPath) -> AdbResult<Option<Scalar>> {
        self.read(|value| value.scalar_at(at))
    }

    fn kind_at(&self, at: &VPath) -> AdbResult<Option<NodeKind>> {
        self.read(|value| value.kind_at(at))
    }

    fn len_at(&self, at: &VPath) -> AdbResult<usize> {
        self.read(|value| value.len_at(at))
    }

    fn keys_at(&self, at: &VPath) -> AdbResult<Vec<String>> {
        self.read(|value| value.keys_at(at))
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

        self.read(|value| value.exists_at(at))
    }

    fn leaf_at(&self, at: &VPath) -> AdbResult<Scalar> {
        self.read(|value| value.leaf_at(at))
    }

    fn value_at(&self, at: &VPath) -> AdbResult<Value> {
        self.read(|value| value.value_at(at))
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
        if let Some(draft) = self.draft().as_mut() {
            return draft.ensure_container(at, list);
        }

        let empty = Vnode::container(list);

        // A container of that kind already in place is left as it is.
        let value = self.value_to_rewrite(at, |node| match node {
            Some(node) => Ok(node.kind()? == empty.kind()),
            None => Ok(false),
        })?;

        let Some(mut value) = value else {
            return Ok(());
        };

        // A value with no room for a container at `at` refuses it, rather than be written back unchanged.
        value.put(at, value.reach(at), empty)?;

        self.write(&value)
    }

    fn remove(&self, at: &VPath) -> AdbResult<bool> {
        // An accessor operation that stores a value anywhere but at an element of a list hands the vnode it stores,
        // with the removal it asks for: the vnode takes the place of the one removed, in the same write.
        if let Some(vnode) = replacement::take(self) {
            self.replace(at, vnode)?;

            return Ok(true);
        }

        if let Some(draft) = self.draft().as_mut() {
            return draft.remove(at);
        }

        // Nothing at `at` leaves nothing to remove.
        let Some(mut value) = self.value_to_rewrite(at, |node| Ok(node.is_none()))? else {
            return Ok(false);
        };

        let removed = value.remove(at);
        self.write(&value)?;

        Ok(removed)
    }
}

#[cfg(test)]
mod tests {
    use std::{assert_matches, cell::RefCell, collections::BTreeMap, sync::Arc};

    use super::*;
    use crate::{
        access::{
            edits::{
                assert_leads,
                assert_remembers,
                each_edit,
                far_down,
                innermost,
                reads,
                reads_of,
                told,
                Edit,
                Edits,
            },
            make_room,
            replace,
            store,
            ArchivedReader,
            MemTree,
        },
        codec::{encode, Depth, Layout, NodeEncoder},
        data::{AData, AIdentifiable, AMut, Map, MapMut},
        error::AdbError,
        ArborDb,
    };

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

    /// Asserts that each read through `cursor`, at each of [`PATHS`], answers as `value` decoded whole does.
    #[track_caller]
    fn assert_reads_as(cursor: &impl Reader, value: &Value) {
        for path in PATHS {
            let at = vp(path);

            assert_eq!(reads(cursor, &at), reads_of(value, &at), "a read at '{path}'");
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
                ("value_at", cursor.value_at(&at).map(drop)),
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
    const OPERATIONS: [Operation; 28] = [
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
        |w| w.value_at(&VPath::root()).map(|value| format!("{value:?}")),
        |w| w.value_at(&vp("xs")).map(|value| format!("{value:?}")),
        |w| w.value_at(&vp("n/x")).map(|value| format!("{value:?}")),
        |w| w.exists_at(&VPath::root()).map(|exists| exists.to_string()),
        |w| w.exists_at(&vp("xs[5]")).map(|exists| exists.to_string()),
        |w| w.remove(&vp("fresh")).map(|removed| removed.to_string()),
        |w| w.put_scalar(&vp("xs[0]"), Scalar::Bool(true)).map(|()| String::new()),
    ];

    /// A value whose `store` is the function that it holds.
    struct Stored<F: Fn(&dyn Writer, &VPath) -> AdbResult<()>>(F);

    impl<F: Fn(&dyn Writer, &VPath) -> AdbResult<()>> AData for Stored<F> {
        type Mut<'t> = MapMut<'t, i64>;
        type Ref<'t> = Map<'t, i64>;

        fn store<W: Writer>(&self, writer: &W, at: &VPath) -> AdbResult<()> {
            (self.0)(writer, at)
        }

        fn load<R: Reader>(_: &R, _: &VPath) -> AdbResult<Self> {
            unreachable!("only stored")
        }
    }

    /// Runs `meanwhile`, given `cursor`, while a draft is open, which `access::store` opens, then writes.
    fn with_a_draft(cursor: &Arc<dyn Writer + '_>, meanwhile: impl Fn(&dyn Writer)) {
        let stored = Stored(|writer, _| {
            meanwhile(writer);

            Ok(())
        });

        store(cursor, &VPath::root(), &stored).unwrap();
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

        // Each operation straight through a cursor, then through one with a draft open.
        let direct: Raw<'_> = w.fetch_mut("d/direct").unwrap().unwrap();
        let answers = run(&*direct.cursor);

        // Each answers alike, and the draft, written in one write, leaves the value the operations left in the file.
        let drafted: Raw<'_> = w.fetch_mut("d/drafted").unwrap().unwrap();
        with_a_draft(&drafted.cursor, |cursor| assert_eq!(run(cursor), answers));
        assert_eq!(w.load_value("d/drafted").unwrap(), w.load_value("d/direct").unwrap());
        assert_ne!(w.load_value("d/drafted").unwrap(), Some(sample()));
    }

    /// Stores `value`, of any shape, at `at` through `writer`, one vnode at a time.
    fn store_whole(value: &Value, writer: &dyn Writer, at: &VPath) -> AdbResult<()> {
        match value {
            Value::Leaf(scalar) => writer.put_scalar(at, scalar.clone()),
            Value::List(elements) => {
                writer.ensure_container(at, true)?;

                (0..)
                    .zip(elements)
                    .try_for_each(|(index, element)| store_whole(element, writer, &at.child_index(index)))
            }
            Value::Node(fields) => {
                writer.ensure_container(at, false)?;

                fields
                    .iter()
                    .try_for_each(|(name, field)| store_whole(field, writer, &at.child_name(name)))
            }
        }
    }

    /// Makes `edit` through `writer`, and returns whether it removed a vnode.
    fn make(edit: &Edit, writer: &Arc<dyn Writer + '_>) -> AdbResult<bool> {
        match edit {
            Edit::Scalar(at, scalar) => writer.put_scalar(at, scalar.clone())?,
            Edit::Container(at, list) => writer.ensure_container(at, *list)?,
            Edit::Vnode(at, vnode) => replace(writer, at, &Stored(|writer, at| store_whole(vnode, writer, at)))?,
            Edit::Removal(at) => return writer.remove(at),
            Edit::Room(at, index) => drop(make_room(writer, at, *index)?),
        }

        Ok(false)
    }

    /// Edits drawn at random, made through a writer that edits a value, and on that value.
    struct Drawn<'t> {
        /// The writer: a cursor, or a tree made from the value.
        writer: Arc<dyn Writer + 't>,
        /// The edits left to draw, and the value in memory.
        state:  RefCell<(Edits, Value)>,
    }

    impl Drawn<'_> {
        /// Makes `count` edits, each of which, and each read after it, must answer alike through both.
        fn run(&self, count: usize) {
            let (edits, value) = &mut *self.state.borrow_mut();

            for _ in 0..count {
                let edit = edits.draw(value);
                assert_eq!(told(make(&edit, &self.writer)), told(edit.on(value)), "{edit:?}");

                for _ in 0..4 {
                    let at = edits.path();
                    assert_eq!(
                        reads(&self.writer, &at),
                        reads_of(value, &at),
                        "at '{at}', after {edit:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn a_path_leads_to_the_same_vnode_as_in_a_value_after_each_edit_with_a_draft_open_or_not() {
        let db = ArborDb::create_in_memory().unwrap();
        let table = db.open_table("t").unwrap();
        let w = table.write().unwrap();

        let (value, paths, edits) = each_edit(30);
        let path = APath::parse("v").unwrap();
        w.store_value(&path, &value).unwrap();
        let raw: Raw<'_> = w.fetch_mut(&path).unwrap().unwrap();

        for edit in &edits {
            let mut edited = value.clone();
            let answer = told(edit.on(&mut edited));

            let make_it = || {
                assert_leads(&raw.cursor, &paths, &value, None);
                assert_eq!(told(make(edit, &raw.cursor)), answer, "{edit:?}");
                assert_leads(&raw.cursor, &paths, &edited, Some(edit));
            };

            // The file holds the edited value then, in as many bytes as it is encoded into:
            // a scalar put in place of a wider one leaves none of its bytes behind.
            let assert_stored = || {
                let stored = w.read_value_at(&path, None, |root| Ok((root.to_value()?, root.blob_len())));
                let encoded = encode(&edited, w.value_layout(), Depth::default()).unwrap().len();
                assert_eq!(stored.unwrap(), (edited.clone(), encoded), "{edit:?}");
            };

            make_it();
            assert_stored();
            w.store_value(&path, &value).unwrap();

            with_a_draft(&raw.cursor, |_| make_it());
            assert_stored();
            w.store_value(&path, &value).unwrap();
        }
    }

    #[test]
    fn a_cursor_answers_each_edit_and_each_read_as_a_value_does_with_a_draft_open_or_not() {
        let db = ArborDb::create_in_memory().unwrap();
        let table = db.open_table("t").unwrap();
        let w = table.write().unwrap();

        // Below a path that holds its segments itself, one that comes to share some, and one that shares most of them.
        for steps in [0, 15, 30] {
            w.store_value("v", &Value::new_empty_node()).unwrap();

            let raw: Raw<'_> = w.fetch_mut("v").unwrap().unwrap();
            let drawn = Drawn {
                writer: Arc::clone(&raw.cursor),
                state:  RefCell::new((Edits::new(steps), Value::new_empty_node())),
            };

            // By turns on the file and on a draft of its entry, through the same paths.
            for _ in 0..4 {
                drawn.run(100);
                with_a_draft(&raw.cursor, |_| drawn.run(300));
                assert_eq!(w.load_value("v").unwrap().as_ref(), Some(&drawn.state.borrow().1));
            }
        }
    }

    #[test]
    fn a_tree_made_from_a_value_answers_and_writes_as_a_cursor_does_over_a_file_that_holds_it() {
        let db = ArborDb::create_in_memory().unwrap();
        let table = db.open_table("t").unwrap();
        let w = table.write().unwrap();
        w.store_value("v", &sample()).unwrap();

        let raw: Raw<'_> = w.fetch_mut("v").unwrap().unwrap();
        let tree = MemTree::from(sample());

        assert_eq!(run(&tree), run(&*raw.cursor));
        assert_eq!(Some(tree.to_value()), w.load_value("v").unwrap());
        assert_ne!(tree.into_value(), sample());
    }

    // A tree serves one thread at a time, here behind the `Arc<dyn Writer>` that an accessor holds.
    #[allow(clippy::arc_with_non_send_sync)]
    #[test]
    fn a_tree_made_from_a_value_answers_each_edit_and_each_read_as_that_value_does() {
        for steps in [0, 15, 30] {
            let tree = Arc::new(MemTree::from(Value::new_empty_node()));
            let drawn = Drawn {
                writer: Arc::clone(&tree) as Arc<dyn Writer>,
                state:  RefCell::new((Edits::new(steps), Value::new_empty_node())),
            };

            for _ in 0..16 {
                drawn.run(100);
                assert_eq!(tree.to_value(), drawn.state.borrow().1);
            }
        }
    }

    #[test]
    fn each_read_of_a_cursor_has_the_paths_remember_where_the_vnodes_stand_with_a_draft_open_or_not() {
        let db = ArborDb::create_in_memory().unwrap();
        let table = db.open_table("t").unwrap();
        let w = table.write().unwrap();
        w.store_value("v", &far_down()).unwrap();

        let raw: Raw<'_> = w.fetch_mut("v").unwrap().unwrap();
        assert_remembers(&raw.cursor);

        with_a_draft(&raw.cursor, |cursor| {
            // In the bytes of the entry, which the first scalar leaves as wide, then in the value that they hold.
            for scalar in [Scalar::I64(2), Scalar::Null, Scalar::I64(1)] {
                assert_remembers(cursor);

                let list = innermost();
                cursor.put_scalar(&list.child_index(0), scalar).unwrap();
                assert!(list.remembers());
            }

            assert_remembers(cursor);
        });
    }

    #[test]
    fn a_handle_has_the_cursor_that_it_holds_read_a_vnode_whole() {
        // Three elements that share their bytes: a cursor that reads the list whole refuses to go through them again.
        // The reads that a handle would make in its place, one for each vnode, would find nothing wrong there.
        let shared = NodeEncoder::blob(Layout::NEWEST, Depth::default(), |enc| {
            enc.begin()?;
            let text = enc.leaf(&Scalar::Str("x".repeat(100)))?;

            Ok(enc.list(&[text; 3]))
        });
        let shared = shared.unwrap();

        let db = ArborDb::create_in_memory().unwrap();
        let table = db.open_table("t").unwrap();
        let w = table.write().unwrap();
        let path = APath::parse("v").unwrap();
        w.store_value(&path, &sample()).unwrap();
        w.store_blob_at(&path, &shared).unwrap();

        let snapshot = || ArchivedReader::new(&*shared, 0, Depth::default()).unwrap();
        let raw: Raw<'_> = w.fetch_mut(&path).unwrap().unwrap();

        let boxed_reader: Box<dyn Reader + '_> = Box::new(snapshot());
        let arced_reader: Arc<dyn Reader + '_> = Arc::new(snapshot());
        let boxed: Box<dyn Writer + '_> = Box::new(Arc::clone(&raw.cursor));
        let handles: [&dyn Reader; 4] = [&boxed_reader, &arced_reader, &boxed, &raw.cursor];

        for (at, handle) in handles.into_iter().enumerate() {
            assert_matches!(
                handle.value_at(&VPath::root()),
                Err(AdbError::Corrupt(_)),
                "the handle {at}"
            );

            for index in 0..3 {
                assert_eq!(
                    handle.leaf_at(&VPath::root().child_index(index)).unwrap(),
                    Scalar::Str("x".repeat(100))
                );
            }
        }
    }

    #[test]
    fn a_cursor_reads_the_file_as_the_transaction_leaves_it_through_paths_followed_before() {
        let db = ArborDb::create_in_memory().unwrap();
        let table = db.open_table("t").unwrap();
        let w = table.write().unwrap();

        // `[<n>, <n + 1>]`, thirty objects below the root, beside a text that has them stand elsewhere in the bytes.
        let object = |name: &str, held| Value::Node(BTreeMap::from([(String::from(name), held)]));
        let value = |n: i64| {
            let numbers = Value::List(vec![leaf(n), leaf(n + 1)]);
            let mut value = (0..30).fold(numbers, |held, _| object("way", held));
            value.set_value("before", Value::Leaf(Scalar::Str("x".repeat(n as usize))));

            value
        };

        w.store_value("v", &value(1)).unwrap();
        w.store_value("other", &value(50)).unwrap();

        let raw: Raw<'_> = w.fetch_mut("v").unwrap().unwrap();
        let list = (0..30).fold(VPath::root(), |at, _| at.child_name("way"));
        let read = || {
            assert_eq!(raw.cursor.len_at(&list).unwrap(), 2);

            [0, 1].map(|index| raw.cursor.leaf_at(&list.child_index(index)).unwrap())
        };

        let numbers = |n: i64| [Scalar::I64(n), Scalar::I64(n + 1)];
        assert_eq!(read(), numbers(1));

        // Each of these changes the file that the cursor reads, or puts another one in its place.
        let changes: [(&dyn Fn() -> AdbResult<()>, i64); 4] = [
            (&|| w.store_value("v", &value(20)), 20),
            (&|| w.rm("v").and_then(|_| w.cp("other", "v")), 50),
            (&|| w.store_value("v", &value(3)), 3),
            (&|| w.rm("v").and_then(|_| w.mv("other", "v")), 50),
        ];

        for (change, n) in changes {
            change().unwrap();
            assert_eq!(read(), numbers(n));
            assert_eq!(read(), numbers(n));
        }
    }
}
