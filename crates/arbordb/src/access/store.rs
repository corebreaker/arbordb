//! Storing a value through the writer of a mutable accessor in one write: [`store`].
//!
//! [`AData::store`] writes a value through a [`Writer`] one vnode at a time: a container, then what it holds.
//! Through the cursor of `WriteTxn::fetch_mut`, each write is a mutation of the transaction of its own,
//! which a unique index judges alone, and which a refusal takes back alone:
//! an index would judge each state the value goes through, and the writes before a refused one would stay.
//! Nothing in the trait marks where a value begins and ends, and the trait, public, stays as it is.
//!
//! So [`store`] asks its writer, through a slot of the running thread that names the writer by its address,
//! to lend it the value it edits. A cursor of this crate lends the value of its file, decoded:
//! `data` is stored into it in memory, through an [`EditWriter`], which changes it, and reads it back,
//! as the same writes through the cursor would; [`store`] then asks the cursor to put the edited value
//! in place of its file's, and the cursor writes it in one write, as an operation of a typed accessor writes a vnode
//! ([`replacement`](super::replacement)): the value lands whole, or a refusal or a failure leaves the file as it was.
//! Each errand rides on a read, [`exists_at`](super::Reader::exists_at) at the root, which any other writer,
//! one of the caller's own or one that wraps a cursor, answers as the read it is:
//! the value is then stored through it, one write at a time.
//! A cursor that a writer passes that read on to, while the errand names the writer, answers it reading nothing,
//! so that it checks and records nothing a write by write store would not: the read carries the errand, no more.

use super::{edit::EditWriter, Writer};
use crate::{data::AData, error::AdbResult, path::VPath, value::Value};

use std::{cell::RefCell, ptr, sync::Arc};

thread_local! {
    /// The errand sent, on this thread, to the writer of the value [`store`] stores, and its answer.
    static ERRAND: RefCell<Option<Request>> = const { RefCell::new(None) };
}

/// What [`store`] asks of a cursor of this crate.
enum Errand {
    /// Lend the value of its file, decoded.
    Lend,
    /// Put this value in place of its file's, in one write.
    Put(Value),
}

/// What a cursor of this crate answers to an [`Errand`] it ran.
enum Answer {
    /// The value of its file, decoded.
    Lent(Value),
    /// The value is in place.
    Put,
}

/// An errand sent to one writer, then the answer of that writer.
struct Request {
    /// The address of the writer the errand is sent to, the only one that may run it.
    to:     *const (),
    /// The errand, until the writer takes it.
    errand: Option<Errand>,
    /// The answer of the writer, once it ran the errand.
    answer: Option<Answer>,
}

/// The errand sent to a writer, pending until it is dropped, whether the writer ran it or not.
///
/// The request it replaced, if any, is then pending again.
struct Sent {
    /// The request that was pending when this one was made.
    previous: Option<Request>,
}

impl Sent {
    /// Sends `errand` to the writer at the address `to`.
    fn new(to: *const (), errand: Errand) -> Self {
        let request = Request {
            to,
            errand: Some(errand),
            answer: None,
        };

        Self {
            previous: ERRAND.replace(Some(request)),
        }
    }

    /// The answer of the writer, if it ran the errand.
    fn answer(&self) -> Option<Answer> {
        ERRAND.with_borrow_mut(|request| request.as_mut().and_then(|request| request.answer.take()))
    }
}

impl Drop for Sent {
    fn drop(&mut self) {
        ERRAND.set(self.previous.take());
    }
}

/// Stores `data` at `at` through `writer`, the writer of a mutable accessor, as [`AData::store`] does,
/// but in one write through the accessor of [`WriteTxn::fetch_mut`](crate::txn::WriteTxn::fetch_mut).
///
/// Through that accessor, [`AData::store`] makes one mutation of the transaction per write:
/// a container, then each value it holds. A unique index judges each state the value goes through,
/// and so may refuse a value it would accept whole; a refusal takes back the refused write alone,
/// and leaves the writes before it, neither the value that was there nor the one stored.
/// `store` stores the value into the file's, decoded in memory, with the same writes,
/// then puts the result in place of the file's value in one mutation:
/// the value lands whole, or a refusal, or any failure, leaves the file as it was.
/// A value stored so is the one that [`AData::store`] stores: a struct writes its fields into the object there,
/// and leaves its others, while a scalar, a list, a map, an option or an enum takes the place of what it finds.
/// A store that changes nothing writes nothing.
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
pub fn store<D: AData>(writer: &Arc<dyn Writer + '_>, at: &VPath, data: &D) -> AdbResult<()> {
    // Any other writer lends nothing: the value is stored through it, one write at a time.
    let Some(Answer::Lent(value)) = send(writer, Errand::Lend)? else {
        return data.store(writer, at);
    };

    let edited = EditWriter::new(value);
    data.store(&edited, at)?;

    send(writer, Errand::Put(edited.into_value()))?;

    Ok(())
}

/// Sends `errand` to `writer`, riding on a read at the root, and returns the answer of the writer, if it ran it.
fn send(writer: &Arc<dyn Writer + '_>, errand: Errand) -> AdbResult<Option<Answer>> {
    let sent = Sent::new(Arc::as_ptr(writer).cast(), errand);
    writer.exists_at(&VPath::root())?;

    Ok(sent.answer())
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

/// Runs the errand sent to `writer`, if [`store`] sent it one, and returns whether it ran it:
/// `lend` lends the value of the writer's file, decoded, and `put` puts a value in place of it in one write.
pub(crate) fn serve<W: ?Sized>(
    writer: &W,
    lend: impl FnOnce() -> AdbResult<Value>,
    put: impl FnOnce(Value) -> AdbResult<()>,
) -> AdbResult<bool> {
    let address = ptr::from_ref(writer).cast::<()>();

    let errand = ERRAND.with_borrow_mut(|request| match request {
        Some(request) if ptr::eq(request.to, address) => request.errand.take(),
        _ => None,
    });

    let answer = match errand {
        Some(Errand::Lend) => Answer::Lent(lend()?),
        Some(Errand::Put(value)) => {
            put(value)?;

            Answer::Put
        }
        None => return Ok(false),
    };

    ERRAND.with_borrow_mut(|request| {
        if let Some(request) = request {
            request.answer = Some(answer);
        }
    });

    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        access::{MemWriter, Reader},
        data::{AIdentifiable, AMut, Map, MapMut, Scalar},
        error::AdbError,
        ArborDb,
    };

    use std::collections::BTreeMap;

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

        // `AData::store` on its own keeps the write before the failing one.
        assert_eq!(failing.store(&raw.cursor, &root).unwrap_err().to_string(), refusal);
        assert_eq!(w.load_value("v").unwrap(), Some(object(5)));

        // Once no file is at the accessor's path, nothing is lent, nor stored, and no file recreated.
        assert!(w.rm("v").unwrap());

        let missing = store(&raw.cursor, &root, &7_i64);
        assert!(matches!(missing, Err(AdbError::ValueNotFound(path)) if path.to_string() == "v"));
        assert!(!w.exists("v").unwrap());

        // No errand is left pending once a store is done.
        assert!(ERRAND.with_borrow(Option::is_none));
    }

    // A test writer, single-threaded, behind the `Arc<dyn Writer>` an accessor holds.
    #[allow(clippy::arc_with_non_send_sync)]
    #[test]
    fn a_writer_other_than_a_cursor_lends_nothing_and_stores_one_write_at_a_time() {
        let writer = Arc::new(MemWriter::new());
        let shared: Arc<dyn Writer + '_> = Arc::clone(&writer) as Arc<dyn Writer + '_>;

        store(&shared, &VPath::root(), &vec![1_i64, 2]).unwrap();
        assert!(ERRAND.with_borrow(Option::is_none));

        // The builder refuses a second write at a vnode, as it refuses any through `AData::store`.
        let twice = store(&shared, &VPath::root().child_index(0), &3_i64);
        assert!(matches!(twice, Err(AdbError::NodeWrittenTwice(_))));

        drop(shared);
        assert_eq!(
            Arc::into_inner(writer).unwrap().into_value(),
            Value::List(vec![Value::Leaf(Scalar::I64(1)), Value::Leaf(Scalar::I64(2))])
        );
    }

    #[test]
    fn only_the_writer_an_errand_names_runs_it_and_a_pending_one_comes_back_after_another() {
        let (named, other) = (MemWriter::new(), MemWriter::new());
        let lend = || Ok(Value::Leaf(Scalar::I64(1)));

        let first = Sent::new(ptr::from_ref(&named).cast(), Errand::Lend);
        assert!(!serve(&other, lend, |_| unreachable!()).unwrap());

        // The read that carries the errand, passed on to another writer, is known for one there alone.
        assert!(passed_on(&other));
        assert!(!passed_on(&named));
        assert!(first.answer().is_none());
        {
            // An errand sent while another is pending leaves the first as it found it, once done.
            let second = Sent::new(ptr::from_ref(&other).cast(), Errand::Put(Value::Leaf(Scalar::Null)));
            assert!(
                serve(&other, lend, |value| {
                    assert_eq!(value, Value::Leaf(Scalar::Null));

                    Ok(())
                })
                .unwrap()
            );
            assert!(matches!(second.answer(), Some(Answer::Put)));
        }

        assert!(serve(&named, lend, |_| unreachable!()).unwrap());
        assert!(matches!(first.answer(), Some(Answer::Lent(value)) if value == Value::Leaf(Scalar::I64(1))));

        // Run once, the errand is gone, and a read passed on carries it no more.
        assert!(!serve(&named, lend, |_| unreachable!()).unwrap());
        assert!(!passed_on(&other));

        drop(first);
        assert!(ERRAND.with_borrow(Option::is_none));
    }
}
