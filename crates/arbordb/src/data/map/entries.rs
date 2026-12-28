//! `BTreeMap<K, T>` and `HashMap<K, T>` as `AData`: what they store, and what they load.
//!
//! An object holds its fields in the order of their names.
//! That of the keys may be another one, as `2` comes before `10`, and a `HashMap` has none:
//! the entries are put in the order of the names first ([`by_name`]),
//! but for those of a `BTreeMap` whose keys are texts, which stand in it already ([`AMapKey::TEXT`]).
//! So two maps that hold the same entries are stored as the same bytes, whatever their types.
//!
//! Stored over an object that holds a field which it does not, a map clears that object first:
//! no such field survives.

use super::{
    key::{name_of, AMapKey},
    Map,
    MapMut,
};

use crate::{
    access::{Reader, Writer},
    codec::capacity,
    data::{clear::clear_container, AData, NodeEncoder, Stored},
    error::{AdbError, AdbResult},
    path::VPath,
};

use std::{
    borrow::Cow,
    collections::{BTreeMap, HashMap},
    hash::{BuildHasher, Hash},
};

impl<K: AMapKey, T: AData> AData for BTreeMap<K, T> {
    type Mut<'t> = MapMut<'t, T, K>;
    type Ref<'t> = Map<'t, T, K>;

    const COMES_BACK: bool = false;
    const MAY_BE_MISSING: bool = false;
    const MAY_NOT_END: bool = false;
    const STORED: Stored = Stored::Container;

    fn store<W: Writer>(&self, writer: &W, at: &VPath) -> AdbResult<()> {
        match K::TEXT {
            Some(text) => store_entries(self.iter().map(|(key, value)| (text(key), value)), writer, at),
            None => store_entries(borrowed(&by_name(self, at)?), writer, at),
        }
    }

    fn encode_node(&self, enc: &mut NodeEncoder) -> AdbResult<u32> {
        match K::TEXT {
            Some(text) => encode_entries(self.iter().map(|(key, value)| (text(key), value)), enc),
            None => encode_by_name(self, enc),
        }
    }

    fn load<R: Reader>(reader: &R, at: &VPath) -> AdbResult<Self> {
        let mut map = BTreeMap::new();
        load_entries(reader, at, reader.keys_at(at)?, |key, value| map.insert(key, value))?;

        Ok(map)
    }
}

impl<K: AMapKey + Hash, T: AData, S: BuildHasher + Default> AData for HashMap<K, T, S> {
    type Mut<'t> = MapMut<'t, T, K>;
    type Ref<'t> = Map<'t, T, K>;

    const COMES_BACK: bool = false;
    const MAY_BE_MISSING: bool = false;
    const MAY_NOT_END: bool = false;
    const STORED: Stored = Stored::Container;

    fn store<W: Writer>(&self, writer: &W, at: &VPath) -> AdbResult<()> {
        store_entries(borrowed(&by_name(self, at)?), writer, at)
    }

    fn encode_node(&self, enc: &mut NodeEncoder) -> AdbResult<u32> {
        encode_by_name(self, enc)
    }

    fn load<R: Reader>(reader: &R, at: &VPath) -> AdbResult<Self> {
        let names = reader.keys_at(at)?;

        let mut map = HashMap::with_capacity_and_hasher(capacity::<(K, T)>(names.len()), S::default());
        load_entries(reader, at, names, |key, value| map.insert(key, value))?;

        Ok(map)
    }
}

/// The entries of the map at `at`, each with the name of its key, in the order of the names,
/// which is that of the fields of an object.
///
/// Two keys of one name, which only a type of the caller's own has, are refused:
/// one entry would take the place of the other.
fn by_name<'a, K: AMapKey + 'a, T: 'a>(
    entries: impl IntoIterator<Item = (&'a K, &'a T)>,
    at: &VPath,
) -> AdbResult<Vec<(Cow<'a, str>, &'a T)>> {
    let mut named: Vec<_> = entries.into_iter().map(|(key, value)| (name_of(key), value)).collect();
    named.sort_unstable_by(|(name, _), (next, _)| name.cmp(next));

    match named.windows(2).find(|pair| pair[0].0 == pair[1].0) {
        Some(twice) => Err(AdbError::NodeWrittenTwice(at.child_key(&twice[0].0))),
        None => Ok(named),
    }
}

/// The entries that [`by_name`] gives, whose names it owns.
fn borrowed<'a, T>(named: &'a [(Cow<'_, str>, &'a T)]) -> impl ExactSizeIterator<Item = (&'a str, &'a T)> + Clone {
    named.iter().map(|(name, value)| (&**name, *value))
}

/// Stores `entries`, each a name and its value, which stand in the order of the names, in an object at `at`,
/// through `writer`.
fn store_entries<'a, T: AData + 'a, W: Writer>(
    entries: impl Iterator<Item = (&'a str, &'a T)> + Clone,
    writer: &W,
    at: &VPath,
) -> AdbResult<()> {
    writer.ensure_container(at, false)?;

    // An object already there is kept, with its fields: one that holds a field of no entry is cleared,
    // so that no such field survives.
    let held = writer.keys_at(at)?;
    if !held.is_empty() {
        let names: Vec<&str> = entries.clone().map(|(name, _)| name).collect();

        if !held.iter().all(|name| names.binary_search(&name.as_str()).is_ok()) {
            clear_container(writer, at, false)?;
        }
    }

    for (name, value) in entries {
        value.store(writer, &at.child_key(name))?;
    }

    Ok(())
}

/// Writes `entries`, those of a map, into `enc` as an object, in the order of the names of their keys,
/// and returns its offset.
fn encode_by_name<'a, K: AMapKey + 'a, T: AData + 'a>(
    entries: impl IntoIterator<Item = (&'a K, &'a T)>,
    enc: &mut NodeEncoder,
) -> AdbResult<u32> {
    match by_name(entries, &VPath::root()) {
        Ok(named) => encode_entries(borrowed(&named), enc),
        Err(error) => Ok(enc.refuse(error)),
    }
}

/// Writes `entries`, each a name and its value, which stand in the order of the names, into `enc` as an object,
/// and returns its offset.
fn encode_entries<'a, T: AData + 'a>(
    entries: impl ExactSizeIterator<Item = (&'a str, &'a T)>,
    enc: &mut NodeEncoder,
) -> AdbResult<u32> {
    enc.begin()?;

    // Children first: emit each value, collecting its offset, then the object vnode.
    let mut fields = Vec::with_capacity(entries.len());
    for (name, value) in entries {
        fields.push((name, value.encode_node(enc)?));
    }

    Ok(enc.object(&fields))
}

/// Loads, through `reader`, the entries that the object at `at` holds at `names`.
/// `keep` inserts each in the map, and answers the value that its key had there already, if any.
///
/// A name that is that of no key, or that of a key which equals the one of another name, is refused:
/// the map would lose an entry.
///
/// Inlined in the `load` of each map, so that a step down takes one frame of the stack for it, rather than two.
#[inline]
fn load_entries<K: AMapKey, T: AData, R: Reader>(
    reader: &R,
    at: &VPath,
    names: Vec<String>,
    mut keep: impl FnMut(K, T) -> Option<T>,
) -> AdbResult<()> {
    for name in names {
        let entry = at.child_key(&name);

        let Ok(key) = K::from_stored(name) else {
            return Err(AdbError::UnexpectedKey(entry));
        };

        if keep(key, T::load(reader, &entry)?).is_some() {
            return Err(AdbError::UnexpectedKey(entry));
        }
    }

    Ok(())
}
