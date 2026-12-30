//! The vnode an operation of a typed accessor hands its writer with the write that vacates its place,
//! to put there instead: the operation is then one write.
//!
//! An operation that stores a value — [`MapMut::insert`](crate::data::MapMut::insert),
//! [`OptMut::set`](crate::data::OptMut::set), [`DocumentMut::set`](crate::data::DocumentMut::set),
//! [`TaggedMut::set`](crate::data::TaggedMut::set), [`SeqMut::push`](crate::data::SeqMut::push) —
//! puts it in place of the vnode at a path, or past the end of a list.
//! Through the public [`Writer`] trait, that takes several writes:
//! one that vacates the place of what is there, then a write of the value's container, then one of each value it holds.
//! Through the cursor of `WriteTxn::fetch_mut`, each is one mutation of the transaction, which a unique index may
//! refuse, and which is taken back alone: those before a refused one would stay, and a commit would persist them.
//! Nothing in the trait marks where an operation begins and ends, and the trait, public, stays as it is.
//! [`store`](super::store()) is the counterpart for a value that writes into what is there, as `AData::store` does,
//! where an operation here puts its value in place of what it finds.
//!
//! So [`replace`] builds the vnode the value stores in memory, as `WriteTxn::store` builds a value,
//! then asks its writer to vacate the place of the vnode at the path, and offers it, with that write,
//! the new one to put there, through a slot of the running thread that names the writer it is for, by its address.
//! The write that vacates the place of an element of a list puts a `Null` leaf in it,
//! so that the elements after it keep their index; that of any other vnode removes it.
//! [`append`] offers its vnode with a removal past the end of a list, which removes nothing.
//! A [`MutCursor`](super::MutCursor) [takes](take) the vnode with that write, and puts it in place in one write:
//! the value lands whole, or a refusal or a failure takes the write back whole.
//! Any other writer, one of the caller's own or one that wraps a cursor, leaves the offer:
//! it makes the write it is asked for, and the value is then stored at the path through it, one write at a time.

use std::{cell::RefCell, mem::DropGuard, ptr, sync::Arc};

use super::{MemTree, Reader, Tree, Writer};
use crate::{
    codec::Depth,
    data::{AData, Scalar},
    error::AdbResult,
    path::{Segment, VPath},
};

thread_local! {
    /// The vnode offered, on this thread, to the writer of the accessor operation that runs on it.
    static OFFER: RefCell<Option<Offer>> = const { RefCell::new(None) };
}

/// A vnode offered to one writer, to put in place of the next vnode whose place it vacates.
struct Offer {
    /// The address of the writer the vnode is offered to, the only one that may take it.
    to:    *const (),
    /// The vnode, with all that it holds, until the writer takes it.
    vnode: Option<Tree>,
}

/// Offers `vnode` to the writer at the address `to`:
/// the offer is pending until the guard returned is dropped, whether the writer took the vnode or not.
///
/// The offer it replaced, if any, is then pending again: an operation that a writer's write runs,
/// and that offers a vnode of its own, leaves the offer it found as it found it.
fn offer_to(to: *const (), vnode: Tree) -> DropGuard<Option<Offer>, impl FnOnce(Option<Offer>)> {
    let offer = Offer {
        to,
        vnode: Some(vnode),
    };

    DropGuard::new(OFFER.replace(Some(offer)), |previous| OFFER.set(previous))
}

/// Whether the writer that the pending offer names took its vnode.
fn taken() -> bool {
    OFFER.with_borrow(|offer| offer.as_ref().is_some_and(|offer| offer.vnode.is_none()))
}

/// Puts the vnode that `data` stores in place of the vnode at `at`, through `writer`, or at `at` if none is there.
///
/// The vnode is built in memory first, as `WriteTxn::store` builds a value:
/// a write it cannot place, or one at a vnode another write placed, refuses it, and nothing is written.
/// A cursor of this crate puts it in place in one write, with the write it is asked for to [vacate] its place.
/// Through any other writer, the place of the vnode at `at` is vacated, then `data` stored there, one write at a time.
/// Either way, an element of a list keeps its index, and the elements after it theirs.
pub(crate) fn replace<D: AData>(writer: &Arc<dyn Writer + '_>, at: &VPath, data: &D) -> AdbResult<()> {
    offer(writer, at, data, vacate)
}

/// Appends the vnode that `data` stores to a list, at `at`, the index just past its end, through `writer`.
///
/// As [`replace`] does, but no vnode at `at` has a place to vacate:
/// the vnode is offered with a removal that removes nothing.
/// A cursor of this crate takes it there, and appends it in one write;
/// any other writer removes nothing, and `data` is then stored at `at` through it, one write at a time.
pub(crate) fn append<D: AData>(writer: &Arc<dyn Writer + '_>, at: &VPath, data: &D) -> AdbResult<()> {
    offer(writer, at, data, |writer, at| writer.remove(at).map(drop))
}

/// Builds the vnode that `data` stores, then offers it to `writer` with the write `make_way` asks it for at `at`,
/// which a cursor of this crate turns into the write of the vnode at `at`.
/// Any other writer makes that write, and `data` is then stored at `at` through it.
fn offer<D: AData>(
    writer: &Arc<dyn Writer + '_>,
    at: &VPath,
    data: &D,
    make_way: impl FnOnce(&dyn Writer, &VPath) -> AdbResult<()>,
) -> AdbResult<()> {
    // Built where it is to stand, so that no vnode of it goes deeper than the value it is a part of may.
    let depth = Depth::root(writer.max_depth()).below(at.len());
    let built = MemTree::rooted_at(depth);

    // The tree has a root of its own, where the path of an error starts: it is told from the root of the value.
    data.store(&built, &VPath::root()).map_err(|error| error.below(at))?;

    let offered = offer_to(Arc::as_ptr(writer).cast(), built.into_tree());
    let made_way = make_way(&**writer, at);

    // The writer took the vnode, and put it at `at` with the write it was asked for: their one write is the operation.
    if taken() {
        return made_way;
    }

    // Any other writer only made that write: the offer is withdrawn, and the value is stored at `at` after it.
    drop(offered);
    made_way?;

    data.store(writer, at)
}

/// Asks `writer` to vacate the place of the vnode at `at`, for another to take it:
/// an element of a list is replaced by a `Null` leaf, so that the elements after it keep their index,
/// and any other vnode removed. An element past the end of its list gets the `Null` leaf all the same,
/// which the vnode stored there next replaces.
///
/// It is not the `vacate` that the derive puts at the top of an enum's `store` (`arbordb-derive`, `enums/store.rs`):
/// where no element is yet, that one writes nothing, so that a builder accepts the variant written there next;
/// this one writes the leaf all the same, since its write carries the vnode on offer, which a cursor takes there.
fn vacate(writer: &dyn Writer, at: &VPath) -> AdbResult<()> {
    match at.last() {
        Some(Segment::Index(_)) => writer.put_scalar(at, Scalar::Null),
        _ => writer.remove(at).map(drop),
    }
}

/// Takes the vnode offered to `writer`, if the accessor operation running on this thread offered it one:
/// the writer puts it at the path of the write it is asked for, in place of what is there, in that same write.
pub(crate) fn take<W: ?Sized>(writer: &W) -> Option<Tree> {
    let address = ptr::from_ref(writer).cast::<()>();

    OFFER.with_borrow_mut(|offer| match offer {
        Some(offer) if ptr::eq(offer.to, address) => offer.vnode.take(),
        _ => None,
    })
}

#[cfg(test)]
mod tests {
    use std::{assert_matches, cell::Cell, collections::BTreeMap};

    use super::*;
    use crate::{
        data::{AMut, LeafMut, MapMut, OptMut, SeqMut},
        error::AdbError,
        value::Value,
        vnode::NodeKind,
    };

    fn leaf(n: i64) -> Value {
        Value::Leaf(Scalar::I64(n))
    }

    /// A vnode to offer: a leaf that holds `n`.
    fn vnode(n: i64) -> Tree {
        let built = MemTree::new();
        built.put_scalar(&VPath::root(), Scalar::I64(n)).unwrap();

        built.into_tree()
    }

    /// A writer that is not a cursor of this crate: it builds its value in memory,
    /// and counts the writes it is asked for.
    struct Counting {
        /// Where the writes land.
        inner:  MemTree,
        /// How many writes it was asked for.
        writes: Cell<usize>,
    }

    impl Counting {
        fn new() -> Self {
            Self {
                inner:  MemTree::new(),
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

    // A test writer, single-threaded, behind the `Arc<dyn Writer>` an accessor holds.
    #[allow(clippy::arc_with_non_send_sync)]
    #[test]
    fn a_builder_refuses_an_option_set_at_an_element_of_a_list_it_placed_rather_than_shift_the_list() {
        let writer = Arc::new(MemTree::new());
        let shared: Arc<dyn Writer + '_> = Arc::clone(&writer) as Arc<dyn Writer + '_>;
        vec![1_i64, 2, 3].store(&shared, &VPath::root()).unwrap();

        // The `Null` leaf that would vacate the place of the element is a second write at it,
        // which the builder refuses as it refuses any: the option is refused, and no element moves.
        let seq: SeqMut<'_, Option<i64>> = AMut::open(Arc::clone(&shared), VPath::root());
        let refused = seq.get(1).unwrap().unwrap().set(Some(&20));

        assert_matches!(refused, Err(AdbError::NodeWrittenTwice(at)) if at == VPath::root().child_index(1));
        assert!(OFFER.with_borrow(Option::is_none));

        drop((seq, shared));
        assert_eq!(
            Arc::into_inner(writer).unwrap().into_value(),
            Value::List(vec![leaf(1), leaf(2), leaf(3)])
        );
    }

    #[test]
    fn only_the_writer_an_offer_names_takes_its_vnode() {
        let (named, other) = (MemTree::new(), MemTree::new());

        let offered = offer_to(ptr::from_ref(&named).cast(), vnode(1));
        assert!(take(&other).is_none());
        assert!(!taken());

        assert_eq!(take(&named).map(Tree::into_value), Some(leaf(1)));
        assert!(taken());

        // Taken once, the vnode is gone.
        assert!(take(&named).is_none());

        drop(offered);
        assert!(OFFER.with_borrow(Option::is_none));
    }

    #[test]
    fn an_offer_made_while_another_is_pending_leaves_the_first_as_it_found_it() {
        let (outer, inner) = (MemTree::new(), MemTree::new());

        let first = offer_to(ptr::from_ref(&outer).cast(), vnode(1));
        {
            // An operation that a removal runs offers a vnode of its own, which its writer takes.
            let _second = offer_to(ptr::from_ref(&inner).cast(), vnode(2));
            assert!(take(&outer).is_none());
            assert_eq!(take(&inner).map(Tree::into_value), Some(leaf(2)));
            assert!(taken());
        }

        // The first offer is pending again, its vnode untaken.
        assert!(!taken());
        assert_eq!(take(&outer).map(Tree::into_value), Some(leaf(1)));

        drop(first);
        assert!(OFFER.with_borrow(Option::is_none));
    }
}
