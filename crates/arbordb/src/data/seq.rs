//! `Vec<T>` as `AData`: a list vnode with one `T` vnode per element.
//!
//! Stored over a list that holds more elements, it clears that list first, so that none past its length survives.

use super::{
    elements::list_for,
    refs::{AIdentifiable, AMut, ARef},
    AData,
    NodeEncoder,
    Stored,
};

use crate::{
    access::{append, Reader, Writer},
    codec::capacity,
    error::AdbResult,
    path::VPath,
};

use std::{marker::PhantomData, sync::Arc};

impl<T: AData> AData for Vec<T> {
    type Mut<'t> = SeqMut<'t, T>;
    type Ref<'t> = Seq<'t, T>;

    const COMES_BACK: bool = false;
    const MAY_BE_MISSING: bool = false;
    const MAY_NOT_END: bool = false;
    const STORED: Stored = Stored::Container;

    fn store<W: Writer>(&self, writer: &W, at: &VPath) -> AdbResult<()> {
        store_items(self.iter(), writer, at)
    }

    fn encode_node(&self, enc: &mut NodeEncoder) -> AdbResult<u32> {
        encode_items(self.iter(), enc)
    }

    fn load<R: Reader>(reader: &R, at: &VPath) -> AdbResult<Self> {
        let len = reader.len_at(at)?;

        let mut out = Vec::with_capacity(capacity::<T>(len));
        for index in 0..len {
            out.push(T::load(reader, &at.child_index(index as u64))?);
        }

        Ok(out)
    }
}

/// Stores `items` as the elements of a list at `at`, in order, through `writer`:
/// a list already there that holds more is cleared first ([`list_for`]).
#[inline]
pub(super) fn store_items<'a, T: AData + 'a, W: Writer>(
    items: impl ExactSizeIterator<Item = &'a T>,
    writer: &W,
    at: &VPath,
) -> AdbResult<()> {
    list_for(writer, at, items.len())?;

    store_each(items, writer, at)
}

/// Stores `items` as the elements of a list at `at`, as [`store_items`] does,
/// but clears the list already there, if any, whatever it holds.
///
/// The elements of a set or of a heap have no place of their own: the one at an index is another one each time.
/// A struct writes its fields into the object that it finds, and leaves the others:
/// stored over another element, it would take the fields of that one that it does not store.
pub(super) fn store_anew<'a, T: AData + 'a, W: Writer>(
    items: impl ExactSizeIterator<Item = &'a T>,
    writer: &W,
    at: &VPath,
) -> AdbResult<()> {
    list_for(writer, at, 0)?;

    store_each(items, writer, at)
}

/// Stores each of `items` at its index in the list at `at`, in order, through `writer`.
#[inline]
fn store_each<'a, T: AData + 'a, W: Writer>(
    items: impl Iterator<Item = &'a T>,
    writer: &W,
    at: &VPath,
) -> AdbResult<()> {
    for (index, item) in items.enumerate() {
        item.store(writer, &at.child_index(index as u64))?;
    }

    Ok(())
}

/// Loads the elements of the list at `at`, through `reader`, and has `gather` make another collection of them.
pub(super) fn load_items<T: AData, C, R: Reader>(
    reader: &R,
    at: &VPath,
    gather: impl FnOnce(Vec<T>) -> C,
) -> AdbResult<C> {
    /// Calls `gather`, once the elements are loaded, in a frame of its own.
    ///
    /// Inlined, it would have the frame of the `load` hold the room that it takes, to sort the elements of a set, say:
    /// each step down would take as much more of the stack, where the elements are such collections in turn.
    #[inline(never)]
    fn gathered<T, C>(items: Vec<T>, gather: impl FnOnce(Vec<T>) -> C) -> C {
        gather(items)
    }

    Vec::load(reader, at).map(|items| gathered(items, gather))
}

/// Writes `items` into `enc` as the elements of a list, in order, and returns the offset of that list.
#[inline]
pub(super) fn encode_items<'a, T: AData + 'a>(
    items: impl ExactSizeIterator<Item = &'a T>,
    enc: &mut NodeEncoder,
) -> AdbResult<u32> {
    enc.begin()?;

    // Children first: emit each element, collecting its offset, then the list vnode.
    let mut offsets = Vec::with_capacity(items.len());
    for item in items {
        offsets.push(item.encode_node(enc)?);
    }

    Ok(enc.list(&offsets))
}

/// A read accessor for a list of `T`: a `Vec`, or another collection stored as one,
/// such as a `VecDeque`, a `LinkedList`, a `BinaryHeap`, or a slice behind a pointer.
pub struct Seq<'t, T: AData> {
    /// The cursor this accessor reads through.
    reader:  Arc<dyn Reader + 't>,
    /// The intra-value path of the list.
    base:    VPath,
    /// Binds the element type `T` without storing one.
    _marker: PhantomData<fn() -> T>,
}

impl<'t, T: AData> Seq<'t, T> {
    /// The number of elements.
    pub fn len(&self) -> AdbResult<usize> {
        self.reader.len_at(&self.base)
    }

    /// Whether the list is empty.
    pub fn is_empty(&self) -> AdbResult<bool> {
        Ok(self.len()? == 0)
    }

    /// A read accessor for the element at `index`, or `None` if out of range.
    pub fn get(&self, index: usize) -> AdbResult<Option<T::Ref<'t>>> {
        if index >= self.len()? {
            return Ok(None);
        }

        let element = <T::Ref<'t> as ARef<'t>>::open(Arc::clone(&self.reader), self.base.child_index(index as u64));

        Ok(Some(element))
    }
}

impl<T: AData> AIdentifiable for Seq<'_, T> {
    fn path(&self) -> &VPath {
        &self.base
    }
}

impl<'t, T: AData> ARef<'t> for Seq<'t, T> {
    fn open(reader: Arc<dyn Reader + 't>, base: VPath) -> Self {
        Self {
            reader,
            base,
            _marker: PhantomData,
        }
    }
}

/// A read/write accessor for a list of `T`, as [`Seq`] reads one.
pub struct SeqMut<'t, T: AData> {
    /// The cursor this accessor reads and writes through.
    writer:  Arc<dyn Writer + 't>,
    /// The intra-value path of the list.
    base:    VPath,
    /// Binds the element type `T` without storing one.
    _marker: PhantomData<fn() -> T>,
}

impl<'t, T: AData> SeqMut<'t, T> {
    /// The number of elements.
    pub fn len(&self) -> AdbResult<usize> {
        self.writer.len_at(&self.base)
    }

    /// Whether the list is empty.
    pub fn is_empty(&self) -> AdbResult<bool> {
        Ok(self.len()? == 0)
    }

    /// A write accessor for the element at `index`, or `None` if out of range.
    pub fn get(&self, index: usize) -> AdbResult<Option<T::Mut<'t>>> {
        if index >= self.len()? {
            return Ok(None);
        }

        let element = <T::Mut<'t> as AMut<'t>>::open(Arc::clone(&self.writer), self.base.child_index(index as u64));

        Ok(Some(element))
    }

    /// Appends `value` to the end of the list, that of a `BinaryHeap` too, which loads from a list in any order.
    ///
    /// Through an accessor from `fetch_mut`, it is one write of the transaction, whatever the shape of `value`:
    /// the list ends with `value`, or the write is refused — by a unique index, say — and the list is as it was.
    pub fn push(&self, value: &T) -> AdbResult<()> {
        let at = self.base.child_index(self.len()? as u64);

        append(&self.writer, &at, value)
    }
}

impl<T: AData> AIdentifiable for SeqMut<'_, T> {
    fn path(&self) -> &VPath {
        &self.base
    }
}

impl<'t, T: AData> AMut<'t> for SeqMut<'t, T> {
    fn open(writer: Arc<dyn Writer + 't>, base: VPath) -> Self {
        Self {
            writer,
            base,
            _marker: PhantomData,
        }
    }
}
