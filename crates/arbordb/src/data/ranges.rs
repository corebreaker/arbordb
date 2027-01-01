//! `Range<T>`, `RangeInclusive<T>`, `RangeFrom<T>` and `RangeTo<T>` as `AData`: each is stored as an object,
//! which holds its bounds at the names `start` and `end`, or the one that it has.
//!
//! It is what the derive makes of a struct whose fields are these bounds, and a range does all that such a struct does.
//! It tells its fields, for the column of an index to go to one of them (`columns(period.start)`).
//! It is [`AFlatten`]: its bounds may stand among the fields of the struct that holds it.
//! So its `store` writes them into the object that it finds, and leaves whatever else stands there,
//! and its `load` ignores what it does not know: a `RangeFrom` loads what a `Range` stored.
//!
//! Nothing stored tells a `Range` from a `RangeInclusive`: a field that goes from one to the other
//! loads the values stored before, whose `end` it then takes in, or leaves out.

use std::{
    marker::PhantomData,
    ops::{Range, RangeFrom, RangeInclusive, RangeTo},
    sync::Arc,
};

use super::{
    missing::{object_or_nothing, within_reach},
    refs::{AIdentifiable, AMut, ARef},
    AData,
    AFlatten,
    FieldNames,
    NodeEncoder,
    Stored,
    StoredField,
    Tell,
};

use crate::{
    access::{in_one_write, read_many, replace, Reader, Writer},
    error::AdbResult,
    path::VPath,
};

/// A read accessor for a range `R`: a `Range`, a `RangeInclusive`, a `RangeFrom` or a `RangeTo`.
///
/// Its `start` and its `end` open the read accessors of the bounds, those that the range has,
/// and [`get`](Self::get) reads the whole of it:
///
/// ```
/// use std::ops::Range;
///
/// use arbordb::{data::Interval, ArborDb};
///
/// # fn main() -> arbordb::AdbResult<()> {
/// let stays = ArborDb::create_in_memory()?.open_table("stays")?;
///
/// let w = stays.write()?;
/// w.store("room-12", &(3_i64..8))?;
/// w.commit()?;
///
/// let stay: Interval<'_, Range<i64>> = stays.read()?.fetch("room-12")?.expect("it was stored");
///
/// assert_eq!(stay.start().get()?, 3);
/// assert_eq!(stay.get()?, 3..8);
/// # Ok(())
/// # }
/// ```
pub struct Interval<'t, R: AData> {
    /// The cursor this accessor reads through.
    reader:  Arc<dyn Reader + 't>,
    /// The intra-value path of the object that holds the bounds.
    base:    VPath,
    /// Binds the range type `R` without storing one.
    _marker: PhantomData<fn() -> R>,
}

impl<R: AData> Interval<'_, R> {
    /// Reads the range, as a `load` does.
    pub fn get(&self) -> AdbResult<R> {
        R::load(&self.reader, &self.base)
    }
}

impl<R: AData> AIdentifiable for Interval<'_, R> {
    fn path(&self) -> &VPath {
        &self.base
    }
}

impl<'t, R: AData> ARef<'t> for Interval<'t, R> {
    fn open(reader: Arc<dyn Reader + 't>, base: VPath) -> Self {
        Self {
            reader,
            base,
            _marker: PhantomData,
        }
    }
}

/// A read/write accessor for a range `R`: a `Range`, a `RangeInclusive`, a `RangeFrom` or a `RangeTo`.
///
/// Its `start` and its `end` open the write accessors of the bounds, those that the range has,
/// and its `set` changes them all in one write.
pub struct IntervalMut<'t, R: AData> {
    /// The cursor this accessor reads and writes through.
    writer:  Arc<dyn Writer + 't>,
    /// The intra-value path of the object that holds the bounds.
    base:    VPath,
    /// Binds the range type `R` without storing one.
    _marker: PhantomData<fn() -> R>,
}

impl<R: AData> IntervalMut<'_, R> {
    /// Reads the range, as [`Interval::get`] does.
    pub fn get(&self) -> AdbResult<R> {
        // Each bound takes one read, or more.
        read_many(&self.writer, R::FIELDS.len(), || R::load(&self.writer, &self.base))
    }
}

impl<R: AData> AIdentifiable for IntervalMut<'_, R> {
    fn path(&self) -> &VPath {
        &self.base
    }
}

impl<'t, R: AData> AMut<'t> for IntervalMut<'t, R> {
    fn open(writer: Arc<dyn Writer + 't>, base: VPath) -> Self {
        Self {
            writer,
            base,
            _marker: PhantomData,
        }
    }
}

/// Implements `AData` and `AFlatten` for each range, and what its accessors open and set.
///
/// A range is told by its bounds, each by the name at which it is stored, then by how to borrow it from the range,
/// in the order of these names, which is that of the fields in the bytes of an object;
/// then by the expression that makes the range from them.
macro_rules! ranges {
    ($($range:ident: |$held:ident| { $($bound:ident: $value:expr),+ } => $built:expr;)+) => {$(
        impl<T: AData> AData for $range<T> {
            type Mut<'t> = IntervalMut<'t, Self>;
            type Ref<'t> = Interval<'t, Self>;

            const COMES_BACK: bool = false;
            const FIELDS: &'static [StoredField] = &[$((stringify!($bound), &[stringify!($bound)])),+];
            const MAY_BE_MISSING: bool = T::MAY_BE_MISSING;
            const MAY_BE_MISSING_OR_DELEGATED: bool = T::MAY_BE_MISSING_OR_DELEGATED;
            const MAY_NOT_END: bool = T::MAY_NOT_END;
            const STORED: Stored = Stored::Struct(Self::FIELDS, &[T::STORED; [$(stringify!($bound)),+].len()]);
            const STORED_OR_DELEGATED: Stored =
                Stored::Struct(Self::FIELDS, &[T::STORED_OR_DELEGATED; [$(stringify!($bound)),+].len()]);

            fn store<W: Writer>(&self, writer: &W, at: &VPath) -> AdbResult<()> {
                let $held = self;

                writer.ensure_container(at, false)?;
                $(T::store($value, writer, &at.child_name(stringify!($bound)))?;)+

                Ok(())
            }

            fn encode_node(&self, enc: &mut NodeEncoder) -> AdbResult<u32> {
                let $held = self;

                enc.begin()?;

                // Children first: emit each bound, then the object vnode over their offsets.
                let fields = [$((stringify!($bound), T::encode_node($value, enc)?)),+];

                Ok(enc.object(&fields))
            }

            fn load<R: Reader>(reader: &R, at: &VPath) -> AdbResult<Self> {
                if Self::MAY_NOT_END {
                    within_reach::<Self, R>(reader, at)?;
                }

                if Self::MAY_BE_MISSING {
                    object_or_nothing(reader, at)?;
                }

                $(let $bound = T::load(reader, &at.child_name(stringify!($bound)))?;)+

                Ok($built)
            }
        }

        impl<T: AData> AFlatten for $range<T> {
            const NAMES: &'static FieldNames = &FieldNames::new(&[$(stringify!($bound)),+], &[], &[]);

            fn tell_parts<'t, P: Tell<'t>>(&'t self, parts: &mut P) {
                let $held = self;

                $(parts.value(stringify!($bound), $value);)+
            }
        }

        impl<'t, T: AData> Interval<'t, $range<T>> {
            $(
                #[doc = concat!("The read accessor of the `", stringify!($bound), "` of the range.")]
                /// Nothing is read before it is.
                pub fn $bound(&self) -> T::Ref<'t> {
                    <T::Ref<'t> as ARef<'t>>::open(
                        Arc::clone(&self.reader),
                        self.base.child_name(stringify!($bound)),
                    )
                }
            )+
        }

        impl<'t, T: AData> IntervalMut<'t, $range<T>> {
            $(
                #[doc = concat!("The write accessor of the `", stringify!($bound), "` of the range.")]
                /// Nothing is read before it is.
                pub fn $bound(&self) -> T::Mut<'t> {
                    <T::Mut<'t> as AMut<'t>>::open(
                        Arc::clone(&self.writer),
                        self.base.child_name(stringify!($bound)),
                    )
                }
            )+

            /// Puts the bounds of `range` in place of those there, whole, whatever the shape of either.
            /// The object keeps its other fields, as those of a struct that flattens the range.
            ///
            /// Through an accessor from `fetch_mut`, it is one write of the transaction, whatever the bounds:
            /// the range holds them all, or the write is refused — by a unique index, say — and the range is as it was.
            pub fn set(&self, range: &$range<T>) -> AdbResult<()> {
                let $held = range;

                in_one_write(&self.writer, || {
                    self.writer.ensure_container(&self.base, false)?;
                    $(replace(&self.writer, &self.base.child_name(stringify!($bound)), $value)?;)+

                    Ok(())
                })
            }
        }
    )+};
}

ranges! {
    Range: |range| { end: &range.end, start: &range.start } => start..end;
    RangeInclusive: |range| { end: range.end(), start: range.start() } => start..=end;
    RangeFrom: |range| { start: &range.start } => start..;
    RangeTo: |range| { end: &range.end } => ..end;
}
