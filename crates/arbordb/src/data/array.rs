//! `[T; N]` as `AData`: a list vnode with one `T` vnode per element.
//!
//! The type tells how many elements the list holds, where a `Vec<T>` takes any number:
//! an array loads from a list of its own length alone ([`elements_of`]),
//! its accessors open each element without a read, as those of a derived struct open its fields,
//! and none of them adds an element.

use std::{array, marker::PhantomData, sync::Arc};

use smallvec::SmallVec;

use super::{
    elements::{elements_of, list_for},
    refs::{AIdentifiable, AMut, ARef},
    AData,
    NodeEncoder,
    Stored,
};

use crate::{
    access::{Reader, Writer},
    error::AdbResult,
    path::VPath,
};

impl<T: AData, const N: usize> AData for [T; N] {
    type Mut<'t> = ArrayMut<'t, T, N>;
    type Ref<'t> = Array<'t, T, N>;

    const COMES_BACK: bool = false;
    const MAY_BE_MISSING: bool = false;
    const MAY_NOT_END: bool = false;
    const STORED: Stored = Stored::Container;

    fn store<W: Writer>(&self, writer: &W, at: &VPath) -> AdbResult<()> {
        list_for(writer, at, N)?;

        for (index, item) in self.iter().enumerate() {
            item.store(writer, &at.child_index(index as u64))?;
        }

        Ok(())
    }

    fn encode_node(&self, enc: &mut NodeEncoder) -> AdbResult<u32> {
        enc.begin()?;

        // Children first: emit each element, collecting its offset, then the list vnode.
        // A long array of bytes has offsets that would take four times its room on the stack: they go to the heap.
        let mut offsets: SmallVec<u32, 64> = SmallVec::with_capacity(N);
        for item in self {
            offsets.push(item.encode_node(enc)?);
        }

        Ok(enc.list(&offsets))
    }

    fn load<R: Reader>(reader: &R, at: &VPath) -> AdbResult<Self> {
        elements_of(reader, at, N)?;

        // It has the room of the array: it takes none from the heap.
        let mut out: SmallVec<T, N> = SmallVec::new();
        for index in 0..N {
            out.push(T::load(reader, &at.child_index(index as u64))?);
        }

        Ok(out.into_inner().ok().expect("each of the elements was loaded"))
    }
}

/// A read accessor for an array of `N` values of the type `T`.
pub struct Array<'t, T: AData, const N: usize> {
    /// The cursor this accessor reads through.
    reader:  Arc<dyn Reader + 't>,
    /// The intra-value path of the list that holds the elements.
    base:    VPath,
    /// Binds the element type `T` without storing one.
    _marker: PhantomData<fn() -> T>,
}

impl<'t, T: AData, const N: usize> Array<'t, T, N> {
    /// The read accessors of the elements, in order, to take apart by a pattern (`let [x, y, z] = point.elements()`).
    /// None of them is read before its accessor is.
    pub fn elements(&self) -> [T::Ref<'t>; N] {
        array::from_fn(|index| self.element(index))
    }

    /// The read accessor of the element at `index`, or `None` past the end of the array.
    pub fn get(&self, index: usize) -> Option<T::Ref<'t>> {
        (index < N).then(|| self.element(index))
    }

    /// The read accessor of the element at `index`, which the array has.
    fn element(&self, index: usize) -> T::Ref<'t> {
        <T::Ref<'t> as ARef<'t>>::open(Arc::clone(&self.reader), self.base.child_index(index as u64))
    }
}

impl<T: AData, const N: usize> AIdentifiable for Array<'_, T, N> {
    fn path(&self) -> &VPath {
        &self.base
    }
}

impl<'t, T: AData, const N: usize> ARef<'t> for Array<'t, T, N> {
    fn open(reader: Arc<dyn Reader + 't>, base: VPath) -> Self {
        Self {
            reader,
            base,
            _marker: PhantomData,
        }
    }
}

/// A read/write accessor for an array of `N` values of the type `T`.
///
/// It changes the elements, never their number: a `Vec` has a [`push`](super::SeqMut::push).
pub struct ArrayMut<'t, T: AData, const N: usize> {
    /// The cursor this accessor reads and writes through.
    writer:  Arc<dyn Writer + 't>,
    /// The intra-value path of the list that holds the elements.
    base:    VPath,
    /// Binds the element type `T` without storing one.
    _marker: PhantomData<fn() -> T>,
}

impl<'t, T: AData, const N: usize> ArrayMut<'t, T, N> {
    /// The write accessors of the elements, in order, to take apart by a pattern.
    /// None of them is read before its accessor is.
    pub fn elements(&self) -> [T::Mut<'t>; N] {
        array::from_fn(|index| self.element(index))
    }

    /// The write accessor of the element at `index`, or `None` past the end of the array.
    pub fn get(&self, index: usize) -> Option<T::Mut<'t>> {
        (index < N).then(|| self.element(index))
    }

    /// The write accessor of the element at `index`, which the array has.
    fn element(&self, index: usize) -> T::Mut<'t> {
        <T::Mut<'t> as AMut<'t>>::open(Arc::clone(&self.writer), self.base.child_index(index as u64))
    }
}

impl<T: AData, const N: usize> AIdentifiable for ArrayMut<'_, T, N> {
    fn path(&self) -> &VPath {
        &self.base
    }
}

impl<'t, T: AData, const N: usize> AMut<'t> for ArrayMut<'t, T, N> {
    fn open(writer: Arc<dyn Writer + 't>, base: VPath) -> Self {
        Self {
            writer,
            base,
            _marker: PhantomData,
        }
    }
}
