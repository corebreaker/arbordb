//! The vnode an operation of a typed accessor hands its writer with a removal, to put in place of the one it removes:
//! the operation is then one write.
//!
//! An operation that stores a value — [`MapMut::insert`](crate::data::MapMut::insert),
//! [`OptMut::set`](crate::data::OptMut::set), [`SeqMut::push`](crate::data::SeqMut::push) — puts it in place
//! of the vnode at a path. Through the public [`Writer`] trait, that takes several writes:
//! a removal of what is there, then a write of the value's container, then one of each value it holds.
//! Through the cursor of `WriteTxn::fetch_mut`, each is one mutation of the transaction, which a unique index may
//! refuse, and which is taken back alone: those before a refused one would stay, and a commit would persist them.
//! Nothing in the trait marks where an operation begins and ends, and the trait, public, stays as it is.
//!
//! So [`replace`] builds the vnode the value stores in memory, as `WriteTxn::store` builds a value,
//! then asks its writer to remove the vnode at the path, and offers it, with the removal, the new one to put there,
//! through a slot of the running thread that names the writer it is for, by its address.
//! A [`MutCursor`](super::MutCursor) [takes](take) the vnode with the removal, and puts it in place in one write:
//! the value lands whole, or a refusal or a failure takes the write back whole.
//! Any other writer, one of the caller's own or one that wraps a cursor, leaves the offer:
//! it removes the vnode, and the value is then stored through it, one write at a time.

use super::{MemWriter, Writer};
use crate::{data::AData, error::AdbResult, path::VPath, value::Value};

use std::{cell::RefCell, ptr, sync::Arc};

thread_local! {
    /// The vnode offered, on this thread, to the writer of the accessor operation that runs on it.
    static OFFER: RefCell<Option<Offer>> = const { RefCell::new(None) };
}

/// A vnode offered to one writer, to put in place of the next vnode it removes.
struct Offer {
    /// The address of the writer the vnode is offered to, the only one that may take it.
    to:    *const (),
    /// The vnode, until the writer takes it.
    vnode: Option<Value>,
}

/// The offer of a vnode to a writer, pending until it is dropped, whether the writer took the vnode or not.
///
/// The offer it replaced, if any, is then pending again: an operation that a writer's removal runs,
/// and that offers a vnode of its own, leaves the offer it found as it found it.
struct Offered {
    /// The offer that was pending when this one was made.
    previous: Option<Offer>,
}

impl Offered {
    /// Offers `vnode` to the writer at the address `to`.
    fn new(to: *const (), vnode: Value) -> Self {
        let offer = Offer {
            to,
            vnode: Some(vnode),
        };

        Self {
            previous: OFFER.replace(Some(offer)),
        }
    }

    /// Whether the writer took the vnode.
    fn taken(&self) -> bool {
        OFFER.with_borrow(|offer| offer.as_ref().is_some_and(|offer| offer.vnode.is_none()))
    }
}

impl Drop for Offered {
    fn drop(&mut self) {
        OFFER.set(self.previous.take());
    }
}

/// Puts the vnode that `data` stores in place of the vnode at `at`, through `writer`, or at `at` if none is there.
///
/// The vnode is built in memory first, as `WriteTxn::store` builds a value:
/// a write it cannot place, or one at a vnode another write placed, refuses it, and nothing is written.
/// A cursor of this crate puts it in place in one write, with the removal it is asked for:
/// an element of a list keeps its index, and the elements after it theirs.
/// Through any other writer, the vnode at `at` is removed, then `data` stored, one write at a time.
pub(crate) fn replace<D: AData>(writer: &Arc<dyn Writer + '_>, at: &VPath, data: &D) -> AdbResult<()> {
    let built = MemWriter::new();
    data.store(&built, &VPath::root())?;

    let offered = Offered::new(Arc::as_ptr(writer).cast(), built.into_value());
    let removed = writer.remove(at);

    // The writer took the vnode, and put it in place with the removal: their one write is the operation.
    if offered.taken() {
        return removed.map(drop);
    }

    // Any other writer only removed: the offer is withdrawn, and the value stored after the removal, as before.
    drop(offered);
    removed?;

    data.store(writer, at)
}

/// Takes the vnode offered to `writer`, if the accessor operation running on this thread offered it one:
/// the writer puts it in place of the vnode it is asked to remove, in the same write.
pub(crate) fn take<W: ?Sized>(writer: &W) -> Option<Value> {
    let address = ptr::from_ref(writer).cast::<()>();

    OFFER.with_borrow_mut(|offer| match offer {
        Some(offer) if ptr::eq(offer.to, address) => offer.vnode.take(),
        _ => None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        access::Reader,
        data::{AMut, LeafMut, MapMut, OptMut, Scalar, SeqMut},
        vnode::NodeKind,
    };

    use std::{cell::Cell, collections::BTreeMap};

    fn leaf(n: i64) -> Value {
        Value::Leaf(Scalar::I64(n))
    }

    /// A writer that is not a cursor of this crate: it builds its value in memory,
    /// and counts the writes it is asked for.
    struct Counting {
        /// Where the writes land.
        inner:  MemWriter,
        /// How many writes it was asked for.
        writes: Cell<usize>,
    }

    impl Counting {
        fn new() -> Self {
            Self {
                inner:  MemWriter::new(),
                writes: Cell::new(0),
            }
        }

        fn count(&self) {
            self.writes.set(self.writes.get() + 1);
        }
    }

    impl Reader for Counting {
        fn scalar_at(&self, at: &VPath) -> AdbResult<Option<Scalar>> {
            self.inner.scalar_at(at)
        }

        fn kind_at(&self, at: &VPath) -> AdbResult<Option<NodeKind>> {
            self.inner.kind_at(at)
        }

        fn len_at(&self, at: &VPath) -> AdbResult<usize> {
            self.inner.len_at(at)
        }

        fn keys_at(&self, at: &VPath) -> AdbResult<Vec<String>> {
            self.inner.keys_at(at)
        }

        fn exists_at(&self, at: &VPath) -> AdbResult<bool> {
            self.inner.exists_at(at)
        }
    }

    impl Writer for Counting {
        fn put_scalar(&self, at: &VPath, scalar: Scalar) -> AdbResult<()> {
            self.count();
            self.inner.put_scalar(at, scalar)
        }

        fn ensure_container(&self, at: &VPath, list: bool) -> AdbResult<()> {
            self.count();
            self.inner.ensure_container(at, list)
        }

        fn remove(&self, at: &VPath) -> AdbResult<bool> {
            self.count();
            self.inner.remove(at)
        }
    }

    // A test writer, single-threaded, behind the `Arc<dyn Writer>` an accessor holds.
    #[allow(clippy::arc_with_non_send_sync)]
    #[test]
    fn a_writer_other_than_a_cursor_removes_then_stores_one_write_at_a_time() {
        let writer = Arc::new(Counting::new());
        let shared: Arc<dyn Writer + '_> = Arc::clone(&writer) as Arc<dyn Writer + '_>;
        let map: MapMut<'_, Vec<i64>> = AMut::open(Arc::clone(&shared), VPath::root());

        // The writer leaves the offer: it removes the entry, then the list is stored through it, element by element.
        map.insert("xs", &vec![1, 2]).unwrap();
        assert_eq!(writer.writes.get(), 4);

        let list: SeqMut<'_, i64> = map.get("xs").unwrap().unwrap();
        list.push(&3).unwrap();
        assert_eq!(writer.writes.get(), 6);

        let opt: OptMut<'_, i64> = AMut::open(Arc::clone(&shared), VPath::root().child_name("n"));
        opt.set(Some(&4)).unwrap();
        opt.set(None).unwrap();
        assert_eq!(writer.writes.get(), 10);

        // No offer is left pending once an operation is done.
        assert!(OFFER.with_borrow(Option::is_none));

        // The writer reads back what the operations stored: through the accessors, and on its own.
        let last: LeafMut<'_, i64> = list.get(2).unwrap().unwrap();
        let xs = VPath::root().child_name("xs");

        assert_eq!(last.get().unwrap(), 3);
        assert_eq!(map.keys().unwrap(), ["n", "xs"]);
        assert_eq!(shared.kind_at(&xs).unwrap(), Some(NodeKind::List));

        drop((map, list, last, opt, shared));

        let value = Arc::into_inner(writer).unwrap().inner.into_value();
        let expected = Value::Node(BTreeMap::from([
            (String::from("n"), Value::Leaf(Scalar::Null)),
            (String::from("xs"), Value::List(vec![leaf(1), leaf(2), leaf(3)])),
        ]));

        assert_eq!(value, expected);
    }

    #[test]
    fn only_the_writer_an_offer_names_takes_its_vnode() {
        let (named, other) = (MemWriter::new(), MemWriter::new());

        let offered = Offered::new(ptr::from_ref(&named).cast(), leaf(1));
        assert_eq!(take(&other), None);
        assert!(!offered.taken());

        assert_eq!(take(&named), Some(leaf(1)));
        assert!(offered.taken());

        // Taken once, the vnode is gone.
        assert_eq!(take(&named), None);

        drop(offered);
        assert!(OFFER.with_borrow(Option::is_none));
    }

    #[test]
    fn an_offer_made_while_another_is_pending_leaves_the_first_as_it_found_it() {
        let (outer, inner) = (MemWriter::new(), MemWriter::new());

        let first = Offered::new(ptr::from_ref(&outer).cast(), leaf(1));
        {
            // An operation that a removal runs offers a vnode of its own, which its writer takes.
            let second = Offered::new(ptr::from_ref(&inner).cast(), leaf(2));
            assert_eq!(take(&outer), None);
            assert_eq!(take(&inner), Some(leaf(2)));
            assert!(second.taken());
        }

        // The first offer is pending again, its vnode untaken.
        assert!(!first.taken());
        assert_eq!(take(&outer), Some(leaf(1)));

        drop(first);
        assert!(OFFER.with_borrow(Option::is_none));
    }
}
