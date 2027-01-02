//! Storing a value through the writer of a mutable accessor in one write: [`store`].
//!
//! [`AData::store`] writes a value through a [`Writer`] one vnode at a time: a container, then what it holds.
//! Through the cursor of `WriteTxn::fetch_mut`, each write is a mutation of the transaction of its own,
//! which a unique index judges alone, and which a refusal takes back alone:
//! an index would judge each state the value goes through, and the writes before a refused one would stay.
//! Nothing in the trait marks where a value begins and ends, and the trait, public, stays as it is.
//!
//! So [`store`] tells its writer where the value begins and ends,
//! by errands it sends through a slot of the running thread that names the writer by its address.
//! A cursor of this crate opens a draft of its file's entry first ([`Draft`](crate::txn::Draft)):
//! the value is then stored through the cursor as [`AData::store`] stores it, write by write,
//! but each write edits the draft as it would edit the file, and each read reads the draft.
//! Once the value is stored, the cursor writes the draft in place of its file's entry, in one mutation:
//! the value lands whole, or a refusal, or any failure, leaves the file as it was.
//! A store that fails, or panics, has the cursor drop the draft, written nowhere.
//!
//! Each errand rides on a read, [`exists_at`](super::Reader::exists_at) at the root, which any other writer,
//! one of the caller's own or one that wraps a cursor, answers as the read it is:
//! the value is then stored through it, one write at a time.
//! A cursor that a writer passes that read on to, while the errand names the writer, answers it reading nothing,
//! so that it checks and records nothing a write by write store would not: the read carries the errand, no more.
//!
//! An operation of an accessor that takes several writes, and no single vnode to put in place
//! (see [`replacement`](super::replacement)), makes them one as well, through [`in_one_write`].
//! What it reads to know what to write, it reads there too: in the draft, which is in memory,
//! where a read through a cursor with none open finds the file in the transaction again each time.
//! So does one that reads many vnodes, and writes none, through [`read_many`],
//! unless its file is so large that a copy of it would take longer than the reads.

use std::{cell::RefCell, mem::DropGuard, ptr, sync::Arc};

use super::Writer;
use crate::{data::AData, error::AdbResult, path::VPath};

thread_local! {
    /// The errand sent, on this thread, to the writer of the value [`store`] stores, and whether the writer ran it.
    static ERRAND: RefCell<Option<Request>> = const { RefCell::new(None) };
}

/// How many bytes of an entry are copied in the time that a cursor takes for one read of its file.
const BYTES_PER_READ: usize = 4 << 10;

/// What [`store`] asks of a cursor of this crate, about the draft of its file's entry.
pub(crate) enum Errand {
    /// Open a draft, for the writes of the value to edit and the reads to read, unless one is open already:
    /// a value stored inside another one, through the same cursor, is part of it.
    /// It needs the right to change the file.
    Open,
    /// Open one for an operation that looks there for what to write, and may find nothing:
    /// it needs the right to read the file, and that to change it only once the draft is written with a change.
    OpenToSearch,
    /// Open one for an operation that writes nothing, unless the entry holds more bytes than this:
    /// it is an access of the file, as any read is.
    OpenToRead(usize),
    /// Have the element of a list at this path, if any, and those after it take one place further in the draft
    /// (see [`room`](super::room)).
    MakeRoom(VPath),
    /// Write the draft in place of the file's entry, in one mutation, and close it.
    Close,
    /// Close the draft, written nowhere.
    Abort,
}

/// An errand sent to one writer, then whether that writer ran it.
struct Request {
    /// The address of the writer the errand is sent to, the only one that may run it.
    to:     *const (),
    /// The errand, until the writer takes it.
    errand: Option<Errand>,
    /// Whether the writer ran the errand, once it took it: it may decline it.
    ran:    bool,
}

/// Sends `errand` to the writer at the address `to`:
/// the request is pending until the guard returned is dropped, whether the writer ran the errand or not.
///
/// The request it replaced, if any, is then pending again.
fn send_to(to: *const (), errand: Errand) -> DropGuard<Option<Request>, impl FnOnce(Option<Request>)> {
    let request = Request {
        to,
        errand: Some(errand),
        ran: false,
    };

    DropGuard::new(ERRAND.replace(Some(request)), |previous| ERRAND.set(previous))
}

/// Whether the writer that the pending request names ran its errand.
fn ran() -> bool {
    ERRAND.with_borrow(|request| request.as_ref().is_some_and(|request| request.ran))
}

/// Stores `data` at `at` through `writer`, the writer of a mutable accessor, as [`AData::store`] does,
/// but in one write through the accessor of [`WriteTxn::fetch_mut`](crate::txn::WriteTxn::fetch_mut).
///
/// Through that accessor, [`AData::store`] makes one mutation of the transaction per write:
/// a container, then each value it holds. A unique index judges each state the value goes through,
/// and so may refuse a value it would accept whole; a refusal takes back the refused write alone,
/// and leaves the writes before it, neither the value that was there nor the one stored.
/// `store` makes the same writes, but into a copy of the file's entry, in memory, which they edit as they would edit
/// the file — a scalar that keeps the byte width of the leaf there is patched in place —, and which the reads of
/// the store read; it then writes the copy in place of the file's entry, in one mutation:
/// the value lands whole, or a refusal, or any failure, leaves the file as it was.
/// A value stored so is the one that [`AData::store`] stores: a struct writes its fields into the object there,
/// and leaves its others, while a scalar, a list, a map, an option or an enum takes the place of what it finds.
/// A store that changes nothing writes nothing;
/// under `permissions`, it needs the right to change the file all the same.
/// A value stored inside another one through the same accessor is part of it.
///
/// Through any other writer — one of the caller's own, or one that wraps that of an accessor —,
/// `data` is stored as [`AData::store`] stores it, one write at a time.
/// `writer` is the one [`AMut::open`](crate::data::AMut::open) hands an accessor:
/// the cursor of `fetch_mut` is the writer it points to.
///
/// # Errors
///
/// As [`AData::store`] through the writer: [`AdbError::UniqueViolation`](crate::AdbError::UniqueViolation)
/// when a unique index refuses the value, [`AdbError::ValueNotFound`](crate::AdbError::ValueNotFound)
/// once no file is at the accessor's path, and [`AdbError::UnexpectedNode`](crate::AdbError::UnexpectedNode)
/// or [`AdbError::IndexOutOfRange`](crate::AdbError::IndexOutOfRange) for a write the value has no room for.
/// [`AdbError::CannotAccess`](crate::AdbError::CannotAccess) when the transaction changed the file
/// while the value was stored into it, from inside the value's `store`: the change stays, and the value is not stored.
pub fn store<D: AData>(writer: &Arc<dyn Writer + '_>, at: &VPath, data: &D) -> AdbResult<()> {
    in_a_draft(writer, Errand::Open, || data.store(writer, at))
}

/// Has `operation`, one of a mutable accessor, make its writes through `writer`, that of the accessor,
/// as one write of the transaction where that is the cursor of `fetch_mut`:
/// they all land, or none does, as those of a value do through [`store`].
/// Any other writer makes them one at a time. It returns what `operation` answers.
///
/// The reads of `operation`, by which it finds what to write, are no access of the file, as for any other write.
/// Where it finds nothing to write, it needs the right to read the file alone.
pub(crate) fn in_one_write<R>(writer: &Arc<dyn Writer + '_>, operation: impl FnOnce() -> AdbResult<R>) -> AdbResult<R> {
    in_a_draft(writer, Errand::OpenToSearch, operation)
}

/// Has `operation`, one of a mutable accessor that makes `count` reads or more, and no write,
/// make them through `writer`, that of the accessor:
/// in a draft where that is the cursor of `fetch_mut`, unless they take less time than a copy of its file.
/// It returns what `operation` answers.
///
/// They are an access of the file, as any read is, whether they go to a draft or not.
pub(crate) fn read_many<R>(
    writer: &Arc<dyn Writer + '_>,
    count: usize,
    operation: impl FnOnce() -> AdbResult<R>,
) -> AdbResult<R> {
    in_a_draft(
        writer,
        Errand::OpenToRead(count.saturating_mul(BYTES_PER_READ)),
        operation,
    )
}

/// Has `writes` go through `writer` while the draft that `open`, an errand, asks it for is open,
/// then has the draft written, and returns the answer of `writes`.
fn in_a_draft<R>(writer: &Arc<dyn Writer + '_>, open: Errand, writes: impl FnOnce() -> AdbResult<R>) -> AdbResult<R> {
    // Any other writer opens no draft, nor a cursor that has one open already, for a value stored inside another:
    // the writes are then made through it, one at a time, into that draft for the cursor.
    // Nor does a cursor open one for reads that take less time in place, one at a time as well.
    if !send(writer, open)? {
        return writes();
    }

    // Writes that fail, or panic, have the cursor drop the draft, written nowhere, which leaves the file as it was:
    // their error, if any, is the one returned.
    let draft = DropGuard::new(writer, |writer| {
        let _ = send(writer, Errand::Abort);
    });

    let answer = writes()?;

    let written = send(DropGuard::dismiss(draft), Errand::Close)?;
    debug_assert!(written, "the cursor that opened a draft writes it");

    Ok(answer)
}

/// Sends `errand` to `writer`, riding on a read at the root, and returns whether the writer ran it.
pub(super) fn send(writer: &Arc<dyn Writer + '_>, errand: Errand) -> AdbResult<bool> {
    let _sent = send_to(Arc::as_ptr(writer).cast(), errand);
    writer.exists_at(&VPath::root())?;

    Ok(ran())
}

/// Whether [`store`] sent an errand to a writer other than `writer`, still pending:
/// the read at the root that carries it, passed on to `writer` by the writer it names, which wraps it.
pub(crate) fn passed_on<W: ?Sized>(writer: &W) -> bool {
    let address = ptr::from_ref(writer).cast::<()>();

    ERRAND.with_borrow(|request| {
        request
            .as_ref()
            .is_some_and(|request| request.errand.is_some() && !ptr::eq(request.to, address))
    })
}

/// Hands `run` the errand that [`store`] sent `writer`, if it sent it one, and returns whether it did:
/// the read that carried it then reads nothing. `run` answers whether it ran the errand, or declined it.
pub(crate) fn serve<W: ?Sized>(writer: &W, run: impl FnOnce(Errand) -> AdbResult<bool>) -> AdbResult<bool> {
    let address = ptr::from_ref(writer).cast::<()>();

    let errand = ERRAND.with_borrow_mut(|request| match request {
        Some(request) if ptr::eq(request.to, address) => request.errand.take(),
        _ => None,
    });

    let Some(errand) = errand else {
        return Ok(false);
    };

    let ran = run(errand)?;
    ERRAND.with_borrow_mut(|request| request.iter_mut().for_each(|request| request.ran = ran));

    Ok(true)
}

#[cfg(test)]
mod tests {
    use std::{assert_matches, collections::BTreeMap};

    use super::*;
    use crate::{
        access::{MemTree, Reader},
        data::{AIdentifiable, AMut, Map, MapMut, Scalar},
        error::AdbError,
        path::APath,
        txn::{grab::Grab, WriteTxn},
        value::Value,
        ArborDb,
    };

    /// An object of which `store` writes the field `a` alone, as a struct writes its fields into the object there,
    /// then, when `then` names a path, a scalar at it.
    struct Fields {
        /// The field written.
        a:    i64,
        /// The path of a scalar written last, if any.
        then: Option<&'static str>,
    }

    impl AData for Fields {
        type Mut<'t> = MapMut<'t, i64>;
        type Ref<'t> = Map<'t, i64>;

        fn store<W: Writer>(&self, writer: &W, at: &VPath) -> AdbResult<()> {
            writer.ensure_container(at, false)?;
            writer.put_scalar(&at.child_name("a"), Scalar::I64(self.a))?;

            match self.then {
                Some(path) => writer.put_scalar(&VPath::parse(path)?, Scalar::I64(0)),
                None => Ok(()),
            }
        }

        fn load<R: Reader>(_: &R, _: &VPath) -> AdbResult<Self> {
            unreachable!("only stored")
        }
    }

    /// An object of which `store` writes the field `a`, then stores the field `b` with `access::store`,
    /// through `writer`, then fails when `fails`.
    struct Nested<'t> {
        /// The writer `b` is stored through.
        writer: Arc<dyn Writer + 't>,
        /// Whether the store fails once `b` is stored.
        fails:  bool,
    }

    impl AData for Nested<'_> {
        type Mut<'t> = MapMut<'t, i64>;
        type Ref<'t> = Map<'t, i64>;

        fn store<W: Writer>(&self, writer: &W, at: &VPath) -> AdbResult<()> {
            writer.put_scalar(&at.child_name("a"), Scalar::I64(10))?;
            store(&self.writer, &at.child_name("b"), &20_i64)?;

            match self.fails {
                true => Err(AdbError::CannotAccess(String::from("failed"))),
                false => Ok(()),
            }
        }

        fn load<R: Reader>(_: &R, _: &VPath) -> AdbResult<Self> {
            unreachable!("only stored")
        }
    }

    /// An object of which `store` writes the field `a`, then does `meanwhile` through `txn`, before it ends.
    struct Interleaved<'t> {
        /// The transaction `meanwhile` goes through.
        txn:       &'t WriteTxn,
        /// What is done through the transaction once `a` is written.
        meanwhile: fn(&WriteTxn) -> AdbResult<()>,
    }

    impl AData for Interleaved<'_> {
        type Mut<'t> = MapMut<'t, i64>;
        type Ref<'t> = Map<'t, i64>;

        fn store<W: Writer>(&self, writer: &W, at: &VPath) -> AdbResult<()> {
            writer.put_scalar(&at.child_name("a"), Scalar::I64(30))?;

            (self.meanwhile)(self.txn)
        }

        fn load<R: Reader>(_: &R, _: &VPath) -> AdbResult<Self> {
            unreachable!("only stored")
        }
    }

    /// A mutable accessor that holds the cursor `fetch_mut` opened, for a test to store through it directly.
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

    /// `{ a: <a>, b: 2 }`.
    fn object(a: i64) -> Value {
        Value::Node(BTreeMap::from([
            (String::from("a"), Value::Leaf(Scalar::I64(a))),
            (String::from("b"), Value::Leaf(Scalar::I64(2))),
        ]))
    }

    #[test]
    fn a_value_stored_through_a_cursor_writes_into_what_is_there_and_a_failure_writes_nothing() {
        let db = ArborDb::create_in_memory().unwrap();
        let table = db.open_table("t").unwrap();
        let w = table.write().unwrap();
        w.store_value("v", &object(1)).unwrap();

        let raw: Raw<'_> = w.fetch_mut("v").unwrap().unwrap();
        let root = VPath::root();

        // The fields the value does not write stay, as through `AData::store`.
        store(
            &raw.cursor,
            &root,
            &Fields {
                a:    9,
                then: None,
            },
        )
        .unwrap();
        assert_eq!(w.load_value("v").unwrap(), Some(object(9)));

        // A write the value has no room for, after one that it has room for, fails the store whole.
        let failing = Fields {
            a:    5,
            then: Some("b/x"),
        };
        let refusal = "unexpected vnode at 'b': expected object, found leaf";

        assert_eq!(store(&raw.cursor, &root, &failing).unwrap_err().to_string(), refusal);
        assert_eq!(w.load_value("v").unwrap(), Some(object(9)));

        // The cursor goes on reading and writing the file once the draft of the failed store is dropped.
        assert_eq!(
            raw.cursor.scalar_at(&root.child_name("a")).unwrap(),
            Some(Scalar::I64(9))
        );

        // `AData::store` on its own keeps the write before the failing one.
        assert_eq!(failing.store(&raw.cursor, &root).unwrap_err().to_string(), refusal);
        assert_eq!(w.load_value("v").unwrap(), Some(object(5)));

        // Once no file is at the accessor's path, no draft is opened, nothing stored, and no file recreated.
        assert!(w.rm("v").unwrap());

        let missing = store(&raw.cursor, &root, &7_i64);
        assert_matches!(missing, Err(AdbError::ValueNotFound(path)) if path.to_string() == "v");
        assert!(!w.exists("v").unwrap());

        // No errand is left pending once a store is done.
        assert!(ERRAND.with_borrow(Option::is_none));
    }

    #[test]
    fn a_value_stored_inside_another_through_the_same_cursor_is_part_of_it() {
        let db = ArborDb::create_in_memory().unwrap();
        let table = db.open_table("t").unwrap();
        let w = table.write().unwrap();
        w.store_value("v", &object(1)).unwrap();

        let raw: Raw<'_> = w.fetch_mut("v").unwrap().unwrap();
        let root = VPath::root();
        let nested = |fails| Nested {
            writer: Arc::clone(&raw.cursor),
            fails,
        };

        // The inner value lands in the draft of the outer one: the outer store fails, and neither is written.
        let failed = store(&raw.cursor, &root, &nested(true));
        assert_matches!(failed, Err(AdbError::CannotAccess(message)) if message == "failed");
        assert_eq!(w.load_value("v").unwrap(), Some(object(1)));

        // Both land, in the one write of the outer store.
        store(&raw.cursor, &root, &nested(false)).unwrap();

        let expected = Value::Node(BTreeMap::from([
            (String::from("a"), Value::Leaf(Scalar::I64(10))),
            (String::from("b"), Value::Leaf(Scalar::I64(20))),
        ]));

        assert_eq!(w.load_value("v").unwrap(), Some(expected));
        assert!(ERRAND.with_borrow(Option::is_none));
    }

    #[test]
    fn a_change_made_to_the_file_while_a_value_is_stored_into_it_stays_and_the_value_is_refused() {
        let db = ArborDb::create_in_memory().unwrap();
        let table = db.open_table("t").unwrap();
        let w = table.write().unwrap();
        w.store_value("v", &object(1)).unwrap();

        let raw: Raw<'_> = w.fetch_mut("v").unwrap().unwrap();
        let refused = store(
            &raw.cursor,
            &VPath::root(),
            &Interleaved {
                txn:       &w,
                meanwhile: |txn| txn.store_value("v", &object(40)),
            },
        );

        assert_matches!(refused, Err(AdbError::CannotAccess(message)) if message.contains("changed while"));
        assert_eq!(w.load_value("v").unwrap(), Some(object(40)));
    }

    #[test]
    fn the_writes_of_a_value_stored_into_a_file_land_in_it_when_the_store_ends() {
        let db = ArborDb::create_in_memory().unwrap();
        let table = db.open_table("t").unwrap();
        let w = table.write().unwrap();
        w.store_value("v", &object(1)).unwrap();

        // A write through the cursor leaves the file in the write-back cache, whose entry the draft then shares:
        // the writes of the store go to a copy, and the file holds what it held until the store ends.
        let raw: Raw<'_> = w.fetch_mut("v").unwrap().unwrap();
        raw.cursor
            .put_scalar(&VPath::root().child_name("a"), Scalar::I64(9))
            .unwrap();

        let unwritten = Interleaved {
            txn:       &w,
            meanwhile: |txn| {
                assert_eq!(
                    txn.load_value("v")?,
                    Some(object(9)),
                    "a write lands before the store ends"
                );

                Ok(())
            },
        };

        store(&raw.cursor, &VPath::root(), &unwritten).unwrap();
        assert_eq!(w.load_value("v").unwrap(), Some(object(30)));
    }

    #[test]
    fn a_value_stored_into_a_file_lands_on_the_file_at_the_accessors_path_and_never_recreates_it() {
        let db = ArborDb::create_in_memory().unwrap();
        let table = db.open_table("t").unwrap();
        let w = table.write().unwrap();
        let stored = |meanwhile| {
            w.store_value("v", &object(1))?;

            let raw: Raw<'_> = w.fetch_mut("v")?.expect("a file at 'v'");
            store(
                &raw.cursor,
                &VPath::root(),
                &Interleaved {
                    txn: &w,
                    meanwhile,
                },
            )
        };

        // A change elsewhere leaves the file at the accessor's path: the value lands in it.
        stored(|txn| txn.mkdir("d")).unwrap();
        assert_eq!(w.load_value("v").unwrap(), Some(object(30)));

        // The file moved away, and a copy of it in its place: the value lands in the copy, at the accessor's path,
        // and the file moved away keeps what it held.
        stored(|txn| {
            txn.mv("v", "w")?;
            txn.cp("w", "v")
        })
        .unwrap();
        assert_eq!(w.load_value("v").unwrap(), Some(object(30)));
        assert_eq!(w.load_value("w").unwrap(), Some(object(1)));

        // Once no file is at the accessor's path, the value is refused, and no file recreated.
        let missing = stored(|txn| txn.rm("v").map(drop));
        assert_matches!(missing, Err(AdbError::ValueNotFound(path)) if path.to_string() == "v");
        assert!(!w.exists("v").unwrap());
    }

    #[test]
    fn many_reads_go_to_a_copy_of_the_file_unless_it_holds_more_bytes_than_they_are_worth() {
        let db = ArborDb::create_in_memory().unwrap();
        let table = db.open_table("t").unwrap();
        let w = table.write().unwrap();

        // The length of the entry of the file at `v`, once it holds `value`.
        let entry_len = |value: &Value| {
            w.store_value("v", value).unwrap();

            let state = w.own_state().unwrap();
            let akey = state.resolve(&APath::parse("v").unwrap()).unwrap().unwrap();

            state.entry_blob(akey).unwrap().unwrap().len()
        };

        // The value of a file whose entry holds that many bytes.
        let text = |len| Value::Leaf(Scalar::Str("x".repeat(len)));
        let filling = |bytes| {
            // What an entry holds beside its text, whose length takes as many bytes as that of one a little shorter.
            let head = entry_len(&text(bytes)) - bytes;
            let value = text(bytes - head);
            assert_eq!(entry_len(&value), bytes);

            value
        };

        // A change made to the file meanwhile tells whether the reads after it go to a copy, taken before.
        let goes_to_a_copy = |bytes, count| {
            let value = filling(bytes);
            w.store_value("v", &value).unwrap();

            let raw: Raw<'_> = w.fetch_mut("v").unwrap().unwrap();
            let read = read_many(&raw.cursor, count, || {
                w.store_value("v", &object(1))?;

                raw.cursor.scalar_at(&VPath::root())
            });

            // They write nothing, over that change neither.
            assert_eq!(w.load_value("v").unwrap(), Some(object(1)));

            read.unwrap().as_ref() == value.leaf()
        };

        for count in [1, 3] {
            assert!(goes_to_a_copy(count * BYTES_PER_READ, count));
            assert!(!goes_to_a_copy(count * BYTES_PER_READ + 1, count));
        }

        assert!(!goes_to_a_copy(100, 0));
        assert!(goes_to_a_copy(100, usize::MAX));
    }

    #[test]
    fn a_cursor_tells_whether_it_ran_an_errand() {
        let db = ArborDb::create_in_memory().unwrap();
        let table = db.open_table("t").unwrap();
        let w = table.write().unwrap();
        let list = |scalars: &[Scalar]| Value::List(scalars.iter().cloned().map(Value::Leaf).collect());
        w.store_value("v", &list(&[Scalar::I64(1), Scalar::I64(2)])).unwrap();

        let raw: Raw<'_> = w.fetch_mut("v").unwrap().unwrap();
        let runs = |errand| send(&raw.cursor, errand).unwrap();
        let room = || Errand::MakeRoom(VPath::root().child_index(1));

        // It opens no draft of an entry that holds more bytes than it may copy, and makes room in a draft alone.
        assert!(!runs(Errand::OpenToRead(0)));
        assert!(!runs(room()));

        // It opens none over another, for a write neither.
        assert!(runs(Errand::OpenToSearch));
        assert!(!runs(Errand::OpenToSearch));
        assert!(!runs(Errand::OpenToRead(usize::MAX)));
        assert!(!runs(Errand::Open));

        assert!(runs(room()));
        assert!(runs(Errand::Close));
        assert_eq!(
            w.load_value("v").unwrap(),
            Some(list(&[Scalar::I64(1), Scalar::Null, Scalar::I64(2)]))
        );
    }

    // A test writer, single-threaded, behind the `Arc<dyn Writer>` an accessor holds.
    #[allow(clippy::arc_with_non_send_sync)]
    #[test]
    fn a_writer_other_than_a_cursor_opens_no_draft_and_stores_one_write_at_a_time() {
        let writer = Arc::new(MemTree::new());
        let shared: Arc<dyn Writer + '_> = Arc::clone(&writer) as Arc<dyn Writer + '_>;

        store(&shared, &VPath::root(), &vec![1_i64, 2]).unwrap();
        assert!(ERRAND.with_borrow(Option::is_none));

        // The builder refuses a second write at a vnode, as it refuses any through `AData::store`.
        let twice = store(&shared, &VPath::root().child_index(0), &3_i64);
        assert_matches!(twice, Err(AdbError::NodeWrittenTwice(_)));

        drop(shared);
        assert_eq!(
            Arc::into_inner(writer).unwrap().into_value(),
            Value::List(vec![Value::Leaf(Scalar::I64(1)), Value::Leaf(Scalar::I64(2))])
        );
    }

    #[test]
    fn only_the_writer_an_errand_names_takes_it_and_a_pending_one_comes_back_after_another() {
        let (named, other) = (MemTree::new(), MemTree::new());

        let first = send_to(ptr::from_ref(&named).cast(), Errand::Open);
        assert!(!serve(&other, |_| unreachable!("the errand names another writer")).unwrap());

        // The read that carries the errand, passed on to another writer, is known for one there alone.
        assert!(passed_on(&other));
        assert!(!passed_on(&named));
        assert!(!ran());
        {
            // An errand sent while another is pending leaves the first as it found it, once done.
            let _second = send_to(ptr::from_ref(&other).cast(), Errand::Close);
            assert!(serve(&other, |errand| Ok(matches!(errand, Errand::Close))).unwrap());
            assert!(ran());
        }

        // The first is pending again: its writer takes it, and declines it.
        assert!(serve(&named, |errand| Ok(!matches!(errand, Errand::Open))).unwrap());
        assert!(!ran());

        // Taken once, the errand is gone, and a read passed on carries it no more.
        assert!(!serve(&named, |_| unreachable!("the errand is taken")).unwrap());
        assert!(!passed_on(&other));

        drop(first);
        assert!(ERRAND.with_borrow(Option::is_none));
    }
}
