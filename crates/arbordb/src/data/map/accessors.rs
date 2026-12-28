//! The accessors of a map: [`Map`] (read) and [`MapMut`] (read/write).

use super::key::AMapKey;

use crate::{
    access::{replace, Reader, Writer},
    data::{
        refs::{AIdentifiable, AMut, ARef},
        AData,
    },
    error::{AdbError, AdbResult},
    path::VPath,
};

use std::{marker::PhantomData, sync::Arc};

/// The keys of the map at `base`, whose object holds its entries at `names`, in their own order.
fn keys_of<K: AMapKey>(names: Vec<String>, base: &VPath) -> AdbResult<Vec<K>> {
    let keys = names
        .into_iter()
        .map(|name| K::from_stored(name).map_err(|name| AdbError::UnexpectedKey(base.child_key(name))));

    let mut keys = keys.collect::<AdbResult<Vec<K>>>()?;

    // Those that are texts stand in the order of their names already.
    if K::TEXT.is_none() {
        keys.sort_unstable();
    }

    Ok(keys)
}

/// A read accessor for a map of `T`, whose keys are of the type `K`: a `String` unless it says otherwise.
///
/// Each method reaches an entry at the [name](AMapKey::name) of its key whole, whatever the name:
/// `.` and `..` included, which [`VPath::child_name`] takes for steps,
/// to the map itself and to the vnode that holds it.
/// The [path](AIdentifiable::path) of an entry so holds that name as one,
/// but its text (its `Display`) reads back as another path, or as none, for a name that the text cannot carry:
/// `.`, `..`, the empty one, or one that holds a `/`, a `[` or a `]`.
pub struct Map<'t, T: AData, K: AMapKey = String> {
    /// The cursor this accessor reads through.
    reader:  Arc<dyn Reader + 't>,
    /// The intra-value path of the map object.
    base:    VPath,
    /// Binds the types of the keys and of the values without storing any.
    _marker: PhantomData<fn() -> (K, T)>,
}

impl<'t, T: AData, K: AMapKey> Map<'t, T, K> {
    /// The keys, in their own order, whatever that of their names, in which the object holds the entries.
    ///
    /// Fails, as a `load` does, where the map holds an entry whose name is that of no key
    /// ([`UnexpectedKey`](AdbError::UnexpectedKey)).
    pub fn keys(&self) -> AdbResult<Vec<K>> {
        keys_of(self.reader.keys_at(&self.base)?, &self.base)
    }

    /// The number of entries.
    pub fn len(&self) -> AdbResult<usize> {
        Ok(self.reader.keys_at(&self.base)?.len())
    }

    /// Whether the map is empty.
    pub fn is_empty(&self) -> AdbResult<bool> {
        Ok(self.len()? == 0)
    }

    /// Whether the map contains `key`.
    pub fn contains_key(&self, key: &K::Borrowed) -> AdbResult<bool> {
        self.reader.exists_at(&self.base.child_key(K::name(key)))
    }

    /// A read accessor for the value under `key`, or `None` if absent.
    pub fn get(&self, key: &K::Borrowed) -> AdbResult<Option<T::Ref<'t>>> {
        let at = self.base.child_key(K::name(key));
        if !self.reader.exists_at(&at)? {
            return Ok(None);
        }

        Ok(Some(<T::Ref<'t> as ARef<'t>>::open(Arc::clone(&self.reader), at)))
    }
}

impl<T: AData, K: AMapKey> AIdentifiable for Map<'_, T, K> {
    fn path(&self) -> &VPath {
        &self.base
    }
}

impl<'t, T: AData, K: AMapKey> ARef<'t> for Map<'t, T, K> {
    fn open(reader: Arc<dyn Reader + 't>, base: VPath) -> Self {
        Self {
            reader,
            base,
            _marker: PhantomData,
        }
    }
}

/// A read/write accessor for a map of `T`, whose keys are of the type `K`: a `String` unless it says otherwise.
///
/// As [`Map`], each method reaches an entry at the name of its key whole, whatever the name: `.` and `..` included,
/// so that neither a `remove` nor an `insert` there reaches the map itself, nor the vnode that holds it.
pub struct MapMut<'t, T: AData, K: AMapKey = String> {
    /// The cursor this accessor reads and writes through.
    writer:  Arc<dyn Writer + 't>,
    /// The intra-value path of the map object.
    base:    VPath,
    /// Binds the types of the keys and of the values without storing any.
    _marker: PhantomData<fn() -> (K, T)>,
}

impl<'t, T: AData, K: AMapKey> MapMut<'t, T, K> {
    /// The keys, in their own order, as [`Map::keys`] gives them.
    pub fn keys(&self) -> AdbResult<Vec<K>> {
        keys_of(self.writer.keys_at(&self.base)?, &self.base)
    }

    /// A write accessor for the value under `key`, or `None` if absent.
    pub fn get(&self, key: &K::Borrowed) -> AdbResult<Option<T::Mut<'t>>> {
        let at = self.base.child_key(K::name(key));
        if !self.writer.exists_at(&at)? {
            return Ok(None);
        }

        Ok(Some(<T::Mut<'t> as AMut<'t>>::open(Arc::clone(&self.writer), at)))
    }

    /// Inserts (or replaces) the entry of `key`: `value` takes the place of any prior value whole,
    /// so that no field of it survives a change of shape.
    ///
    /// Through an accessor from `fetch_mut`, it is one write of the transaction, whatever the shape of `value`:
    /// the entry holds `value`, or the write is refused — by a unique index, say — and the entry is as it was.
    pub fn insert(&self, key: &K::Borrowed, value: &T) -> AdbResult<()> {
        replace(&self.writer, &self.base.child_key(K::name(key)), value)
    }

    /// Removes the entry of `key`, returning whether it was present.
    pub fn remove(&self, key: &K::Borrowed) -> AdbResult<bool> {
        self.writer.remove(&self.base.child_key(K::name(key)))
    }
}

impl<T: AData, K: AMapKey> AIdentifiable for MapMut<'_, T, K> {
    fn path(&self) -> &VPath {
        &self.base
    }
}

impl<'t, T: AData, K: AMapKey> AMut<'t> for MapMut<'t, T, K> {
    fn open(writer: Arc<dyn Writer + 't>, base: VPath) -> Self {
        Self {
            writer,
            base,
            _marker: PhantomData,
        }
    }
}
