//! `Option<T>` as `AData`: `None` is stored as a present `Null` leaf, `Some(v)` as
//! `v`'s own shape.

use std::{marker::PhantomData, sync::Arc};

use super::{
    refs::{AIdentifiable, AMut, ARef},
    AData,
    NodeEncoder,
    Scalar,
    Stored,
};

use crate::{
    access::{replace, Reader, Writer},
    error::AdbResult,
    path::VPath,
};

impl<T: AData> AData for Option<T> {
    type Mut<'t> = OptMut<'t, T>;
    type Ref<'t> = Opt<'t, T>;

    // A value is loaded from the vnode of the option.
    const COMES_BACK: bool = T::COMES_BACK;
    // Where nothing stands, it is `None`, whatever the type of its value.
    const MAY_BE_MISSING: bool = true;
    const MAY_NOT_END: bool = false;
    // `None` is a `Null` leaf: only a value may be a scalar of another kind, or hold a field.
    const STORED: Stored = T::STORED;
    const STORED_OR_DELEGATED: Stored = T::STORED_OR_DELEGATED;

    fn store<W: Writer>(&self, writer: &W, at: &VPath) -> AdbResult<()> {
        match self {
            None => writer.put_scalar(at, Scalar::Null),
            Some(value) => value.store(writer, at),
        }
    }

    fn encode_node(&self, enc: &mut NodeEncoder) -> AdbResult<u32> {
        // `None` is a present `Null` leaf; `Some(v)` takes `v`'s own shape.
        match self {
            None => enc.leaf(&Scalar::Null),
            Some(value) => value.encode_node(enc),
        }
    }

    fn load<R: Reader>(reader: &R, at: &VPath) -> AdbResult<Self> {
        if !reader.exists_at(at)? {
            return Ok(None);
        }

        match reader.scalar_at(at)? {
            Some(Scalar::Null) => Ok(None),
            _ => Ok(Some(T::load(reader, at)?)),
        }
    }
}

/// A read accessor for an optional `T`.
pub struct Opt<'t, T: AData> {
    /// The cursor this accessor reads through.
    reader:  Arc<dyn Reader + 't>,
    /// The intra-value path the optional value would occupy.
    base:    VPath,
    /// Binds the inner type `T` without storing one.
    _marker: PhantomData<fn() -> T>,
}

impl<'t, T: AData> Opt<'t, T> {
    /// Whether a value is present (not a null leaf).
    pub fn is_some(&self) -> AdbResult<bool> {
        if !self.reader.exists_at(&self.base)? {
            return Ok(false);
        }

        Ok(!matches!(self.reader.scalar_at(&self.base)?, Some(Scalar::Null)))
    }

    /// The inner read accessor if a value is present.
    pub fn get(&self) -> AdbResult<Option<T::Ref<'t>>> {
        if !self.is_some()? {
            return Ok(None);
        }

        let inner = <T::Ref<'t> as ARef<'t>>::open(Arc::clone(&self.reader), self.base.clone());

        Ok(Some(inner))
    }
}

impl<T: AData> AIdentifiable for Opt<'_, T> {
    fn path(&self) -> &VPath {
        &self.base
    }
}

impl<'t, T: AData> ARef<'t> for Opt<'t, T> {
    fn open(reader: Arc<dyn Reader + 't>, base: VPath) -> Self {
        Self {
            reader,
            base,
            _marker: PhantomData,
        }
    }
}

/// A read/write accessor for an optional `T`.
pub struct OptMut<'t, T: AData> {
    /// The cursor this accessor reads and writes through.
    writer:  Arc<dyn Writer + 't>,
    /// The intra-value path the optional value would occupy.
    base:    VPath,
    /// Binds the inner type `T` without storing one.
    _marker: PhantomData<fn() -> T>,
}

impl<'t, T: AData> OptMut<'t, T> {
    /// Sets the option: the value, or the `Null` leaf of `None`, takes the place of whatever was there whole,
    /// so that no field of it survives a change of shape.
    /// An option that is an element of a list stays in its place, and the elements after it in theirs.
    ///
    /// Through an accessor from `fetch_mut`, it is one write of the transaction, whatever the shape of the value:
    /// the option holds it, or the write is refused — by a unique index, say — and the option is as it was.
    /// Through a writer of the caller's own, what was there is removed, then the value stored, one write at a time;
    /// at an element of a list, a `Null` leaf takes the place of the element first, which the value then replaces.
    pub fn set(&self, value: Option<&T>) -> AdbResult<()> {
        match value {
            None => replace(&self.writer, &self.base, &None::<T>),
            Some(value) => replace(&self.writer, &self.base, value),
        }
    }

    /// Clears the option to `None` (a null leaf).
    pub fn clear(&self) -> AdbResult<()> {
        self.set(None)
    }
}

impl<T: AData> AIdentifiable for OptMut<'_, T> {
    fn path(&self) -> &VPath {
        &self.base
    }
}

impl<'t, T: AData> AMut<'t> for OptMut<'t, T> {
    fn open(writer: Arc<dyn Writer + 't>, base: VPath) -> Self {
        Self {
            writer,
            base,
            _marker: PhantomData,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::*;
    use crate::{
        access::ArchivedReader,
        codec::{self, Depth, Layout},
        value::Value,
    };

    #[test]
    fn an_absent_optional_value_is_none() {
        let entry = codec::encode(&Value::Node(BTreeMap::new()), Layout::NEWEST, Depth::default()).unwrap();
        let reader = Arc::new(ArchivedReader::new(entry, 0, Depth::default()).unwrap());

        // No vnode at all where the value would sit, not even a null leaf.
        let opt: Opt<'_, i64> = ARef::open(reader, VPath::root().child_name("n"));

        assert!(!opt.is_some().unwrap());
    }
}
