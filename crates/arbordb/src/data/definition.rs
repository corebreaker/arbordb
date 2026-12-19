//! The [`AData`] composite trait.

use super::{
    encode::NodeEncoder,
    refs::{AMut, ARef},
};

use crate::{
    access::{MemWriter, Reader, Writer},
    error::AdbResult,
    path::VPath,
};

/// A type that stores into, and loads from, one value's vnode tree.
///
/// Implemented automatically by `#[derive(AData)]`. Scalars implement it too (as a
/// single leaf), so decomposition is uniform: every field is stored and loaded
/// through this same trait, at a [`VPath`] relative to the value's root.
pub trait AData: Sized {
    /// Write accessor produced by `WriteTxn::fetch_mut` (an `ArborXxxMut` or
    /// [`LeafMut`](super::LeafMut)).
    type Mut<'t>: AMut<'t>;

    /// Read accessor produced by `ReadTxn::fetch` (an `ArborXxx` or [`Leaf`](super::Leaf)).
    type Ref<'t>: ARef<'t>;

    /// Whether [`store`](Self::store) may write a scalar other than `Null` at its vnode,
    /// the leaf that an index column reads its value from.
    /// It is `false` for a type stored as a container, or as a `Null` leaf, whatever its value:
    /// a list, a map, a derived struct, and a derived enum, but for an untagged one,
    /// which stores the element of a newtype variant bare, as a scalar where the element's type may be one;
    /// an `Option` and a type stored as another one (`into`) take that of the type they store.
    /// The derive of an index refuses a column on a field of such a type, which would read `Null` for every value
    /// (see [`AIndexed`](crate::index::AIndexed)).
    /// An impl written by hand keeps the default, `true`, which refuses no column.
    /// Public only so that the code the derive generates can declare and check it from the user's crate;
    /// it is **not** part of the stable API.
    #[doc(hidden)]
    const SCALAR: bool = true;

    /// Writes `self` at `at`, through `writer`, in place of the vnode there, if any.
    ///
    /// A scalar, `None` and a derived enum take the place of that vnode whole, and so do a list and a map:
    /// one that finds a container of its kind there, holding more than it stores, clears it first,
    /// so that none of the elements past its length, nor of the fields it does not hold, survives.
    /// A derived struct writes its fields into the object there, and leaves the others,
    /// as the fields of a flattened struct merge into the object of its parent ([`AFlatten`](super::AFlatten)):
    /// a field of another name keeps its vnode, and so does a field that the struct skips (`skip_store_if`).
    /// To put a struct in place of a vnode whole, vacate the place first: remove the vnode,
    /// or put a `Null` leaf in place of an element of a list, which keeps its index,
    /// as [`OptMut::set`](super::OptMut::set) and [`MapMut::insert`](super::MapMut::insert) do.
    ///
    /// Building a value for `WriteTxn::store`, a list or a map that would clear a container another field stored
    /// is refused, as any write that would replace a vnode an earlier write placed, and nothing is written.
    fn store<W: Writer>(&self, writer: &W, at: &VPath) -> AdbResult<()>;

    /// Reconstructs a value from the subtree rooted at `at`.
    fn load<R: Reader>(reader: &R, at: &VPath) -> AdbResult<Self>;

    /// Emits `self` as one vnode into `enc`, children first, returning its offset —
    /// the direct encode path behind `WriteTxn::store`, which bypasses the
    /// intermediate [`Value`](crate::Value) tree.
    ///
    /// The default builds a `Value` through [`store`](Self::store) and encodes that,
    /// so every implementor is correct with no extra work; the scalars, containers,
    /// and simple derived structs override it to emit straight into the blob (a plain
    /// `#[derive(AData)]` struct with a `flatten` or `store_with` field keeps the
    /// default). An override MUST produce the byte-for-byte blob the default would.
    #[doc(hidden)]
    fn encode_node(&self, enc: &mut NodeEncoder) -> AdbResult<u32> {
        let writer = MemWriter::new();
        self.store(&writer, &VPath::root())?;

        Ok(enc.value(&writer.into_value()))
    }
}
