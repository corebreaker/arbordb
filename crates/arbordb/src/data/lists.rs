//! `VecDeque<T>`, `LinkedList<T>` and `BinaryHeap<T>` as `AData`: a list vnode with one `T` vnode per element,
//! as that of a `Vec<T>` is, whose accessors they take.
//!
//! The elements of the first two stand in their order. A heap has none but the one in which it pops them:
//! it is stored in that order, the greatest element first, so that two heaps which hold the same elements
//! are stored as the same bytes, whatever was pushed first.
//! It loads from a list in any order: an accessor pushes a new element at the end, whatever it is.

use super::{
    seq::{encode_items, load_items, store_anew, store_items},
    AData,
    NodeEncoder,
    Seq,
    SeqMut,
    Stored,
};

use crate::{
    access::{Reader, Writer},
    error::AdbResult,
    path::VPath,
};

use std::collections::{BinaryHeap, LinkedList, VecDeque};

impl<T: AData> AData for VecDeque<T> {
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
        Vec::load(reader, at).map(Self::from)
    }
}

impl<T: AData> AData for LinkedList<T> {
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
        load_items(reader, at, Self::from_iter)
    }
}

/// The elements of `heap`, in the order in which it pops them: the greatest first.
fn as_popped<T: Ord>(heap: &BinaryHeap<T>) -> impl ExactSizeIterator<Item = &T> {
    let mut items: Vec<&T> = heap.iter().collect();
    items.sort_unstable_by(|item, other| other.cmp(item));

    items.into_iter()
}

impl<T: AData + Ord> AData for BinaryHeap<T> {
    type Mut<'t> = SeqMut<'t, T>;
    type Ref<'t> = Seq<'t, T>;

    const COMES_BACK: bool = false;
    const MAY_BE_MISSING: bool = false;
    const MAY_NOT_END: bool = false;
    const STORED: Stored = Stored::Container;

    fn store<W: Writer>(&self, writer: &W, at: &VPath) -> AdbResult<()> {
        store_anew(as_popped(self), writer, at)
    }

    fn encode_node(&self, enc: &mut NodeEncoder) -> AdbResult<u32> {
        encode_items(as_popped(self), enc)
    }

    fn load<R: Reader>(reader: &R, at: &VPath) -> AdbResult<Self> {
        load_items(reader, at, Self::from)
    }
}
