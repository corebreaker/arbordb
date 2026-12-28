//! `BTreeSet<T>` and `HashSet<T>` as `AData`: a list vnode with one `T` vnode per element,
//! in the order of the elements.
//!
//! A `HashSet` has no order of its own, and takes that of its elements, which must so be `Ord`:
//! two sets that hold the same elements are stored as the same bytes, whatever their types.
//!
//! A set loads from a list in any order, and holds once an element that stands there several times:
//! a field that was a `Vec`, and becomes a set, loads the lists stored before.
//! So no look-up may count on the order of the list: the accessors go over its elements, one after the other.

use super::{
    refs::{AIdentifiable, AMut, ARef},
    seq::{encode_items, load_items, store_anew},
    AData,
    NodeEncoder,
    Stored,
};

use crate::{
    access::{in_one_write, make_room, read_many, Reader, Writer},
    error::AdbResult,
    path::VPath,
};

use std::{
    cmp::Ordering,
    collections::{BTreeSet, HashSet},
    hash::{BuildHasher, Hash},
    marker::PhantomData,
    sync::Arc,
};

impl<T: AData + Ord> AData for BTreeSet<T> {
    type Mut<'t> = SetMut<'t, T>;
    type Ref<'t> = Set<'t, T>;

    const COMES_BACK: bool = false;
    const MAY_BE_MISSING: bool = false;
    const MAY_NOT_END: bool = false;
    const STORED: Stored = Stored::Container;

    fn store<W: Writer>(&self, writer: &W, at: &VPath) -> AdbResult<()> {
        store_anew(self.iter(), writer, at)
    }

    fn encode_node(&self, enc: &mut NodeEncoder) -> AdbResult<u32> {
        encode_items(self.iter(), enc)
    }

    fn load<R: Reader>(reader: &R, at: &VPath) -> AdbResult<Self> {
        load_items(reader, at, Self::from_iter)
    }
}

/// The elements of `set`, in their order.
fn in_order<T: Ord, S>(set: &HashSet<T, S>) -> impl ExactSizeIterator<Item = &T> {
    let mut items: Vec<&T> = set.iter().collect();
    items.sort_unstable();

    items.into_iter()
}

impl<T: AData + Ord + Hash, S: BuildHasher + Default> AData for HashSet<T, S> {
    type Mut<'t> = SetMut<'t, T>;
    type Ref<'t> = Set<'t, T>;

    const COMES_BACK: bool = false;
    const MAY_BE_MISSING: bool = false;
    const MAY_NOT_END: bool = false;
    const STORED: Stored = Stored::Container;

    fn store<W: Writer>(&self, writer: &W, at: &VPath) -> AdbResult<()> {
        store_anew(in_order(self), writer, at)
    }

    fn encode_node(&self, enc: &mut NodeEncoder) -> AdbResult<u32> {
        encode_items(in_order(self), enc)
    }

    fn load<R: Reader>(reader: &R, at: &VPath) -> AdbResult<Self> {
        load_items(reader, at, Self::from_iter)
    }
}

/// Looks for `value` in the list at `base`, through `reader`, as `binary_search` does in a slice:
/// it answers the index of the element that equals it, or, as an error, the one at which to insert it,
/// that of the first element that is greater.
/// It loads each element in turn, until it finds the value: the list may stand in any order.
fn search<T: AData + Ord, R: Reader>(value: &T, reader: &R, base: &VPath) -> AdbResult<Result<usize, usize>> {
    let len = reader.len_at(base)?;
    let mut place = len;

    for index in 0..len {
        let held = T::load(reader, &base.child_index(index as u64))?;

        match held.cmp(value) {
            Ordering::Equal => return Ok(Ok(index)),
            Ordering::Greater => place = place.min(index),
            Ordering::Less => {}
        }
    }

    Ok(Err(place))
}

/// A read accessor for a set of `T`: a `BTreeSet` or a `HashSet`.
pub struct Set<'t, T: AData> {
    /// The cursor this accessor reads through.
    reader:  Arc<dyn Reader + 't>,
    /// The intra-value path of the list that holds the elements.
    base:    VPath,
    /// Binds the element type `T` without storing one.
    _marker: PhantomData<fn() -> T>,
}

impl<'t, T: AData + Ord> Set<'t, T> {
    /// The number of elements in the list of the set, where another type may have stored several that are equal:
    /// the set, once loaded, holds one of them.
    pub fn len(&self) -> AdbResult<usize> {
        self.reader.len_at(&self.base)
    }

    /// Whether the set is empty.
    pub fn is_empty(&self) -> AdbResult<bool> {
        Ok(self.len()? == 0)
    }

    /// Whether the set holds `value`.
    ///
    /// It loads the elements one after the other, until it finds the value:
    /// to look for many, [`load`](AData::load) the set.
    pub fn contains(&self, value: &T) -> AdbResult<bool> {
        Ok(search(value, &self.reader, &self.base)?.is_ok())
    }

    /// A read accessor for the element at `index`, or `None` if out of range: the least one stands at 0,
    /// unless another type stored the list, in an order of its own.
    pub fn get(&self, index: usize) -> AdbResult<Option<T::Ref<'t>>> {
        if index >= self.len()? {
            return Ok(None);
        }

        let element = <T::Ref<'t> as ARef<'t>>::open(Arc::clone(&self.reader), self.base.child_index(index as u64));

        Ok(Some(element))
    }
}

impl<T: AData> AIdentifiable for Set<'_, T> {
    fn path(&self) -> &VPath {
        &self.base
    }
}

impl<'t, T: AData> ARef<'t> for Set<'t, T> {
    fn open(reader: Arc<dyn Reader + 't>, base: VPath) -> Self {
        Self {
            reader,
            base,
            _marker: PhantomData,
        }
    }
}

/// A read/write accessor for a set of `T`: a `BTreeSet` or a `HashSet`.
///
/// It gives no accessor to an element, which a change could make equal to another one, or have stand out of order:
/// [remove](Self::remove) the element, then [insert](Self::insert) the one that takes its place.
///
/// Each of these calls loads the elements one after the other: to change many, load the set, then store it whole.
pub struct SetMut<'t, T: AData> {
    /// The cursor this accessor reads and writes through.
    writer:  Arc<dyn Writer + 't>,
    /// The intra-value path of the list that holds the elements.
    base:    VPath,
    /// Binds the element type `T` without storing one.
    _marker: PhantomData<fn() -> T>,
}

impl<'t, T: AData + Ord> SetMut<'t, T> {
    /// The number of elements, as [`Set::len`] counts them.
    pub fn len(&self) -> AdbResult<usize> {
        self.writer.len_at(&self.base)
    }

    /// Whether the set is empty.
    pub fn is_empty(&self) -> AdbResult<bool> {
        Ok(self.len()? == 0)
    }

    /// Whether the set holds `value`.
    pub fn contains(&self, value: &T) -> AdbResult<bool> {
        // An access of the file, which the reads of the elements in a copy of it are not.
        let len = self.len()?;

        read_many(&self.writer, len, || {
            Ok(search(value, &self.writer, &self.base)?.is_ok())
        })
    }

    /// Inserts `value` at its place in the order of the elements, returning whether the set lacked it:
    /// one that holds it already is left as it is.
    ///
    /// Through an accessor from `fetch_mut`, it is one write of the transaction, whatever the shape of `value`:
    /// the set holds `value`, or the write is refused — by a unique index, say — and the set is as it was.
    pub fn insert(&self, value: &T) -> AdbResult<bool> {
        in_one_write(&self.writer, || {
            let Err(index) = search(value, &self.writer, &self.base)? else {
                return Ok(false);
            };

            let place = make_room(&self.writer, &self.base, index)?;
            value.store(&self.writer, &place)?;

            Ok(true)
        })
    }

    /// Removes `value`, returning whether the set held it.
    ///
    /// It takes out each element that equals `value`, of which a list that another type stored may hold several.
    /// Through an accessor from `fetch_mut`, it is one write of the transaction, as an [`insert`](Self::insert) is.
    pub fn remove(&self, value: &T) -> AdbResult<bool> {
        in_one_write(&self.writer, || {
            let mut equal = Vec::new();
            for index in 0..self.len()? {
                let at = self.base.child_index(index as u64);

                if T::load(&self.writer, &at)?.cmp(value).is_eq() {
                    equal.push(at);
                }
            }

            // From the last one to the first: a removal moves none of those that are left to remove.
            (equal.iter().rev()).try_for_each(|at| self.writer.remove(at).map(drop))?;

            Ok(!equal.is_empty())
        })
    }
}

impl<T: AData> AIdentifiable for SetMut<'_, T> {
    fn path(&self) -> &VPath {
        &self.base
    }
}

impl<'t, T: AData> AMut<'t> for SetMut<'t, T> {
    fn open(writer: Arc<dyn Writer + 't>, base: VPath) -> Self {
        Self {
            writer,
            base,
            _marker: PhantomData,
        }
    }
}
