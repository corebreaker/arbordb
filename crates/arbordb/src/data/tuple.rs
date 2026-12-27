//! Tuples of one to twelve elements as `AData`: a list vnode with one vnode per element, each of its own type.
//!
//! The type tells how many elements the list holds, and what each is.
//! So a tuple loads from a list of its own length alone ([`elements_of`]),
//! and its accessors open each element without a read, as those of a derived struct open its fields.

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

use std::{marker::PhantomData, sync::Arc};

/// A read accessor for a tuple `T`, of one to twelve elements.
///
/// Its `elements` gives the read accessors of the elements, in a tuple of as many, to take apart by a pattern:
///
/// ```
/// use arbordb::{data::Tuple, ArborDb};
///
/// # fn main() -> arbordb::AdbResult<()> {
/// let ticks = ArborDb::create_in_memory()?.open_table("ticks")?;
///
/// let w = ticks.write()?;
/// w.store("last", &(1_700_000_000_i64, 41.5_f64))?;
/// w.commit()?;
///
/// let last: Tuple<'_, (i64, f64)> = ticks.read()?.fetch("last")?.expect("it was stored");
/// let (at, price) = last.elements();
///
/// assert_eq!(at.get()?, 1_700_000_000);
/// assert_eq!(price.get()?, 41.5);
/// # Ok(())
/// # }
/// ```
pub struct Tuple<'t, T: AData> {
    /// The cursor this accessor reads through.
    reader:  Arc<dyn Reader + 't>,
    /// The intra-value path of the list that holds the elements.
    base:    VPath,
    /// Binds the tuple type `T` without storing one.
    _marker: PhantomData<fn() -> T>,
}

impl<T: AData> AIdentifiable for Tuple<'_, T> {
    fn path(&self) -> &VPath {
        &self.base
    }
}

impl<'t, T: AData> ARef<'t> for Tuple<'t, T> {
    fn open(reader: Arc<dyn Reader + 't>, base: VPath) -> Self {
        Self {
            reader,
            base,
            _marker: PhantomData,
        }
    }
}

/// A read/write accessor for a tuple `T`, of one to twelve elements.
///
/// Its `elements` gives the write accessors of the elements, in a tuple of as many, as that of [`Tuple`] does.
pub struct TupleMut<'t, T: AData> {
    /// The cursor this accessor reads and writes through.
    writer:  Arc<dyn Writer + 't>,
    /// The intra-value path of the list that holds the elements.
    base:    VPath,
    /// Binds the tuple type `T` without storing one.
    _marker: PhantomData<fn() -> T>,
}

impl<T: AData> AIdentifiable for TupleMut<'_, T> {
    fn path(&self) -> &VPath {
        &self.base
    }
}

impl<'t, T: AData> AMut<'t> for TupleMut<'t, T> {
    fn open(writer: Arc<dyn Writer + 't>, base: VPath) -> Self {
        Self {
            writer,
            base,
            _marker: PhantomData,
        }
    }
}

/// Implements `AData` for the tuples of each length given, and the `elements` of their accessors:
/// each is told by its length, then by the type parameter and the index of each of its elements.
macro_rules! tuples {
    ($($len:literal: $($element:ident $index:tt),+;)+) => {$(
        impl<$($element: AData),+> AData for ($($element,)+) {
            type Mut<'t> = TupleMut<'t, Self>;
            type Ref<'t> = Tuple<'t, Self>;

            const COMES_BACK: bool = false;
            const MAY_BE_MISSING: bool = false;
            const MAY_NOT_END: bool = false;
            const STORED: Stored = Stored::Container;

            fn store<W: Writer>(&self, writer: &W, at: &VPath) -> AdbResult<()> {
                list_for(writer, at, $len)?;
                $(self.$index.store(writer, &at.child_index($index))?;)+

                Ok(())
            }

            fn encode_node(&self, enc: &mut NodeEncoder) -> AdbResult<u32> {
                enc.begin()?;

                // Children first: emit each element, then the list vnode over their offsets.
                let offsets = [$(self.$index.encode_node(enc)?),+];

                Ok(enc.list(&offsets))
            }

            fn load<R: Reader>(reader: &R, at: &VPath) -> AdbResult<Self> {
                elements_of(reader, at, $len)?;

                Ok(($($element::load(reader, &at.child_index($index))?,)+))
            }
        }

        impl<'t, $($element: AData),+> Tuple<'t, ($($element,)+)> {
            /// The read accessors of the elements, in order. None of them is read before its accessor is.
            pub fn elements(&self) -> ($($element::Ref<'t>,)+) {
                ($(<$element::Ref<'t> as ARef<'t>>::open(Arc::clone(&self.reader), self.base.child_index($index)),)+)
            }
        }

        impl<'t, $($element: AData),+> TupleMut<'t, ($($element,)+)> {
            /// The write accessors of the elements, in order. None of them is read before its accessor is.
            pub fn elements(&self) -> ($($element::Mut<'t>,)+) {
                ($(<$element::Mut<'t> as AMut<'t>>::open(Arc::clone(&self.writer), self.base.child_index($index)),)+)
            }
        }
    )+};
}

tuples! {
    1: A 0;
    2: A 0, B 1;
    3: A 0, B 1, C 2;
    4: A 0, B 1, C 2, D 3;
    5: A 0, B 1, C 2, D 3, E 4;
    6: A 0, B 1, C 2, D 3, E 4, F 5;
    7: A 0, B 1, C 2, D 3, E 4, F 5, G 6;
    8: A 0, B 1, C 2, D 3, E 4, F 5, G 6, H 7;
    9: A 0, B 1, C 2, D 3, E 4, F 5, G 6, H 7, I 8;
    10: A 0, B 1, C 2, D 3, E 4, F 5, G 6, H 7, I 8, J 9;
    11: A 0, B 1, C 2, D 3, E 4, F 5, G 6, H 7, I 8, J 9, K 10;
    12: A 0, B 1, C 2, D 3, E 4, F 5, G 6, H 7, I 8, J 9, K 10, L 11;
}
