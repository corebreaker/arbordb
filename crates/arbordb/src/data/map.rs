//! `BTreeMap<String, T>` as `AData`: an object vnode with one `T` vnode per entry, at its key.
//!
//! A key is data, any `String`: `store`, `load` and each method of the accessors reach an entry at its key whole,
//! as one name ([`VPath::child_key`]), `.` and `..` included,
//! which [`VPath::child_name`] takes for steps, to the map itself and to the vnode that holds it.
//! So any map round-trips, whether a `Writer` stores it or the direct encoder, which writes each key as it is.
//!
//! Stored over an object that holds a field it does not, it clears that object first, so that no such field survives.

use super::{
    clear::clear_container,
    refs::{AIdentifiable, AMut, ARef},
    AData,
    NodeEncoder,
    Stored,
};

use crate::{
    access::{replace, Reader, Writer},
    error::AdbResult,
    path::VPath,
};

use std::{collections::BTreeMap, marker::PhantomData, sync::Arc};

impl<T: AData> AData for BTreeMap<String, T> {
    type Mut<'t> = MapMut<'t, T>;
    type Ref<'t> = Map<'t, T>;

    const COMES_BACK: bool = false;
    const MAY_BE_MISSING: bool = false;
    const MAY_NOT_END: bool = false;
    const STORED: Stored = Stored::Container;

    fn store<W: Writer>(&self, writer: &W, at: &VPath) -> AdbResult<()> {
        writer.ensure_container(at, false)?;

        // An object already there is kept, with its fields: one that holds a field `self` does not is cleared,
        // so that no such field survives.
        if writer.keys_at(at)?.iter().any(|name| !self.contains_key(name)) {
            clear_container(writer, at, false)?;
        }

        for (name, value) in self {
            value.store(writer, &at.child_key(name))?;
        }

        Ok(())
    }

    fn encode_node(&self, enc: &mut NodeEncoder) -> AdbResult<u32> {
        enc.begin()?;

        // A `BTreeMap` iterates name-sorted, exactly what `object` requires; emit each
        // value (children first), recording its offset, then the object vnode.
        let mut entries = Vec::with_capacity(self.len());
        for (name, value) in self {
            let off = value.encode_node(enc)?;
            entries.push((name.as_str(), off));
        }

        Ok(enc.object(&entries))
    }

    fn load<R: Reader>(reader: &R, at: &VPath) -> AdbResult<Self> {
        let mut map = BTreeMap::new();
        for name in reader.keys_at(at)? {
            let value = T::load(reader, &at.child_key(&name))?;
            map.insert(name, value);
        }

        Ok(map)
    }
}

/// A read accessor for a `String`-keyed map of `T`.
///
/// Each method reaches an entry at its key whole, whatever the key: `.` and `..` included,
/// which [`VPath::child_name`] takes for steps, to the map itself and to the vnode that holds it.
/// The [path](AIdentifiable::path) of an entry so holds its key as one name,
/// but its text (its `Display`) reads back as another path, or as none, for a key that the text cannot carry:
/// `.`, `..`, the empty key, or one that holds a `/`, a `[` or a `]`.
pub struct Map<'t, T: AData> {
    /// The cursor this accessor reads through.
    reader:  Arc<dyn Reader + 't>,
    /// The intra-value path of the map object.
    base:    VPath,
    /// Binds the value type `T` without storing one.
    _marker: PhantomData<fn() -> T>,
}

impl<'t, T: AData> Map<'t, T> {
    /// The entry names, in order.
    pub fn keys(&self) -> AdbResult<Vec<String>> {
        self.reader.keys_at(&self.base)
    }

    /// The number of entries.
    pub fn len(&self) -> AdbResult<usize> {
        Ok(self.keys()?.len())
    }

    /// Whether the map is empty.
    pub fn is_empty(&self) -> AdbResult<bool> {
        Ok(self.len()? == 0)
    }

    /// Whether the map contains `name`.
    pub fn contains_key(&self, name: &str) -> AdbResult<bool> {
        self.reader.exists_at(&self.base.child_key(name))
    }

    /// A read accessor for the value under `name`, or `None` if absent.
    pub fn get(&self, name: &str) -> AdbResult<Option<T::Ref<'t>>> {
        if !self.contains_key(name)? {
            return Ok(None);
        }

        let value = <T::Ref<'t> as ARef<'t>>::open(Arc::clone(&self.reader), self.base.child_key(name));

        Ok(Some(value))
    }
}

impl<T: AData> AIdentifiable for Map<'_, T> {
    fn path(&self) -> &VPath {
        &self.base
    }
}

impl<'t, T: AData> ARef<'t> for Map<'t, T> {
    fn open(reader: Arc<dyn Reader + 't>, base: VPath) -> Self {
        Self {
            reader,
            base,
            _marker: PhantomData,
        }
    }
}

/// A read/write accessor for a `String`-keyed map of `T`.
///
/// As [`Map`], each method reaches an entry at its key whole, whatever the key: `.` and `..` included,
/// so that neither a `remove` nor an `insert` there reaches the map itself, nor the vnode that holds it.
pub struct MapMut<'t, T: AData> {
    /// The cursor this accessor reads and writes through.
    writer:  Arc<dyn Writer + 't>,
    /// The intra-value path of the map object.
    base:    VPath,
    /// Binds the value type `T` without storing one.
    _marker: PhantomData<fn() -> T>,
}

impl<'t, T: AData> MapMut<'t, T> {
    /// The entry names, in order.
    pub fn keys(&self) -> AdbResult<Vec<String>> {
        self.writer.keys_at(&self.base)
    }

    /// A write accessor for the value under `name`, or `None` if absent.
    pub fn get(&self, name: &str) -> AdbResult<Option<T::Mut<'t>>> {
        if !self.writer.exists_at(&self.base.child_key(name))? {
            return Ok(None);
        }

        let value = <T::Mut<'t> as AMut<'t>>::open(Arc::clone(&self.writer), self.base.child_key(name));

        Ok(Some(value))
    }

    /// Inserts (or replaces) the `name` entry: `value` takes the place of any prior value whole,
    /// so that no field of it survives a change of shape.
    ///
    /// Through an accessor from `fetch_mut`, it is one write of the transaction, whatever the shape of `value`:
    /// the entry holds `value`, or the write is refused — by a unique index, say — and the entry is as it was.
    pub fn insert(&self, name: &str, value: &T) -> AdbResult<()> {
        replace(&self.writer, &self.base.child_key(name), value)
    }

    /// Removes the `name` entry, returning whether it was present.
    pub fn remove(&self, name: &str) -> AdbResult<bool> {
        self.writer.remove(&self.base.child_key(name))
    }
}

impl<T: AData> AIdentifiable for MapMut<'_, T> {
    fn path(&self) -> &VPath {
        &self.base
    }
}

impl<'t, T: AData> AMut<'t> for MapMut<'t, T> {
    fn open(writer: Arc<dyn Writer + 't>, base: VPath) -> Self {
        Self {
            writer,
            base,
            _marker: PhantomData,
        }
    }
}
