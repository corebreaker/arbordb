//! The keys of a map, which are data, any `String`: `.` and `..` included, which a path takes for steps,
//! to the vnode itself and to its parent.
//!
//! A map reaches each entry at its key whole, as one name, through each method of its accessors,
//! and through `store` and `load`, whether the map is a whole value or a field of a struct:
//! a key `.` or `..` reaches neither the map itself nor the vnode that holds it, and any map loads back whole.
//! The path of such an entry holds its key as one name, though its text reads back as another path:
//! a table refuses to create an index with a column over it, since the registry records each column as its text.

#![cfg(feature = "derive")]

use arbordb::{
    access::{self, Writer},
    data::{AIdentifiable, AMut, Map, MapMut, Scalar, SeqMut},
    index::{IndexColumn, IndexDef},
    path::{Segment, VPath},
    txn::WriteTxn,
    AData,
    AdbError,
    ArborDb,
    Value,
};

use std::{collections::BTreeMap, sync::Arc};

/// A note whose tags are a map.
#[derive(AData, Debug, Clone, PartialEq)]
struct Note {
    title: String,
    tags:  BTreeMap<String, i64>,
}

/// The keys that a path takes for steps: to the vnode itself, and to its parent.
const STEPS: [&str; 2] = [".", ".."];

/// A map that holds `entries`.
fn map(entries: &[(&str, i64)]) -> BTreeMap<String, i64> {
    entries.iter().map(|(key, n)| (String::from(*key), *n)).collect()
}

/// A note titled `t`, whose tags hold `entries`.
fn note(entries: &[(&str, i64)]) -> Note {
    Note {
        title: String::from("t"),
        tags:  map(entries),
    }
}

/// The object that holds `entries`, each an `i64`, as the value holds it.
fn object(entries: &[(&str, i64)]) -> Value {
    let entries = entries
        .iter()
        .map(|(key, n)| (String::from(*key), Value::Leaf(Scalar::I64(*n))));

    Value::Node(BTreeMap::from_iter(entries))
}

/// Where a map stands in the value of its file.
#[derive(Clone, Copy, Debug)]
enum Place {
    /// The map is the whole value: a key `..` would reach the root itself, as `.` does.
    Whole,
    /// The map is the tags of a note: a key `..` would reach the note's object, and `.` the map.
    Tags,
}

impl Place {
    /// The path of the file whose value holds the map at this place.
    fn file(self) -> &'static str {
        match self {
            Self::Whole => "whole",
            Self::Tags => "note",
        }
    }

    /// Stores, at the file of this place, a value whose map holds `entries`.
    fn store(self, w: &WriteTxn, entries: &[(&str, i64)]) {
        match self {
            Self::Whole => w.store(self.file(), &map(entries)).unwrap(),
            Self::Tags => w.store(self.file(), &note(entries)).unwrap(),
        }
    }

    /// The value of the file of this place, whose map holds `entries`, as the file holds it.
    fn value(self, entries: &[(&str, i64)]) -> Value {
        match self {
            Self::Whole => object(entries),
            Self::Tags => Value::Node(BTreeMap::from([
                (String::from("tags"), object(entries)),
                (String::from("title"), Value::Leaf(Scalar::Str(String::from("t")))),
            ])),
        }
    }

    /// The map, through a read accessor.
    fn map(self, w: &WriteTxn) -> Map<'static, i64> {
        match self {
            Self::Whole => w.fetch(self.file()).unwrap().unwrap(),
            Self::Tags => w.fetch::<ArborNote>(self.file()).unwrap().unwrap().tags(),
        }
    }

    /// The map, through a mutable accessor.
    fn map_mut(self, w: &WriteTxn) -> MapMut<'_, i64> {
        match self {
            Self::Whole => w.fetch_mut(self.file()).unwrap().unwrap(),
            Self::Tags => w.fetch_mut::<ArborNoteMut>(self.file()).unwrap().unwrap().tags_mut(),
        }
    }
}

/// An accessor that keeps the writer it was opened with: the cursor of `fetch_mut`.
struct Raw<'t> {
    /// The writer of the accessor, the cursor of `fetch_mut`.
    writer: Arc<dyn Writer + 't>,
    /// The path the accessor was opened at, the root of the value.
    base:   VPath,
}

impl AIdentifiable for Raw<'_> {
    fn path(&self) -> &VPath {
        &self.base
    }
}

impl<'t> AMut<'t> for Raw<'t> {
    fn open(writer: Arc<dyn Writer + 't>, base: VPath) -> Self {
        Self {
            writer,
            base,
        }
    }
}

#[test]
fn the_accessors_of_a_map_find_no_entry_at_a_step_that_the_map_does_not_hold() {
    for place in [Place::Whole, Place::Tags] {
        let db = ArborDb::create_in_memory().unwrap();
        let table = db.open_table("t").unwrap();
        let w = table.write().unwrap();
        place.store(&w, &[("a", 1)]);

        // Neither the map itself nor the vnode that holds it is an entry of the map.
        let tags = place.map(&w);
        let tags_mut = place.map_mut(&w);

        for key in STEPS {
            assert!(!tags.contains_key(key).unwrap(), "{place:?} {key:?}");
            assert!(tags.get(key).unwrap().is_none(), "{place:?} {key:?}");
            assert!(tags_mut.get(key).unwrap().is_none(), "{place:?} {key:?}");

            // A removal there removes nothing, and leaves the value as it was.
            assert!(!tags_mut.remove(key).unwrap(), "{place:?} {key:?}");
            assert_eq!(
                w.load_value(place.file()).unwrap(),
                Some(place.value(&[("a", 1)])),
                "{place:?} {key:?}"
            );
        }

        assert_eq!(tags.keys().unwrap(), ["a"], "{place:?}");
        assert_eq!(tags.len().unwrap(), 1, "{place:?}");
        assert_eq!(tags_mut.keys().unwrap(), ["a"], "{place:?}");
    }
}

#[test]
fn the_accessors_of_a_map_insert_read_and_remove_an_entry_at_a_step_as_at_any_other_key() {
    let both = [(".", 30), ("..", 2), ("a", 1)];
    let left = [(".", 30), ("a", 1)];

    for place in [Place::Whole, Place::Tags] {
        let db = ArborDb::create_in_memory().unwrap();
        let table = db.open_table("t").unwrap();

        {
            let w = table.write().unwrap();
            place.store(&w, &[("a", 1)]);

            // Each entry takes its place in the map, beside the others: neither the map nor what holds it is replaced.
            {
                let tags = place.map_mut(&w);
                tags.insert("..", &2).unwrap();
                tags.insert(".", &3).unwrap();
                tags.get(".").unwrap().unwrap().set(&30).unwrap();

                assert_eq!(tags.keys().unwrap(), [".", "..", "a"], "{place:?}");
                assert_eq!(tags.get("..").unwrap().unwrap().get().unwrap(), 2, "{place:?}");
            }

            assert_eq!(
                w.load_value(place.file()).unwrap(),
                Some(place.value(&both)),
                "{place:?}"
            );

            let tags = place.map(&w);
            assert_eq!(tags.keys().unwrap(), [".", "..", "a"], "{place:?}");
            assert_eq!(tags.len().unwrap(), 3, "{place:?}");

            for (key, n) in both {
                assert!(tags.contains_key(key).unwrap(), "{place:?} {key:?}");
                assert_eq!(tags.get(key).unwrap().unwrap().get().unwrap(), n, "{place:?} {key:?}");
            }

            // A removal there removes that entry alone.
            assert!(place.map_mut(&w).remove("..").unwrap(), "{place:?}");
            assert_eq!(
                w.load_value(place.file()).unwrap(),
                Some(place.value(&left)),
                "{place:?}"
            );

            w.commit().unwrap();
        }

        let r = table.read().unwrap();
        assert_eq!(
            r.load_value(place.file()).unwrap(),
            Some(place.value(&left)),
            "{place:?}"
        );
    }
}

#[test]
fn a_map_that_holds_a_step_among_its_keys_loads_back_whole() {
    // Beside the steps, the keys that the text of a path cannot carry either: the empty one, a `/`, a list index.
    let entries = [(".", 1), ("..", 2), ("", 3), ("x/y", 4), ("t[0]", 5), ("a", 6)];
    let db = ArborDb::create_in_memory().unwrap();
    let table = db.open_table("t").unwrap();

    {
        let w = table.write().unwrap();

        // Each key is stored as it is.
        for place in [Place::Whole, Place::Tags] {
            place.store(&w, &entries);
            assert_eq!(
                w.load_value(place.file()).unwrap(),
                Some(place.value(&entries)),
                "{place:?}"
            );
        }

        assert_eq!(w.load::<BTreeMap<String, i64>>("whole").unwrap(), Some(map(&entries)));
        assert_eq!(w.load::<Note>("note").unwrap(), Some(note(&entries)));

        w.commit().unwrap();
    }

    let r = table.read().unwrap();
    assert_eq!(r.load::<BTreeMap<String, i64>>("whole").unwrap(), Some(map(&entries)));
    assert_eq!(r.load::<Note>("note").unwrap(), Some(note(&entries)));
}

#[test]
fn a_map_stored_through_a_writer_keeps_each_key_whole_even_a_step() {
    let dots = map(&[(".", 1), ("..", 2), ("a", 3)]);
    let plain = map(&[("x", 0)]);
    let db = ArborDb::create_in_memory().unwrap();
    let table = db.open_table("t").unwrap();
    let w = table.write().unwrap();

    // Built apart, then put in place in one write: by the accessor of a map of maps, and by that of a list of maps.
    w.store("maps", &BTreeMap::from([(String::from("b"), plain.clone())]))
        .unwrap();
    w.store("list", &vec![plain.clone()]).unwrap();

    {
        let maps: MapMut<'_, BTreeMap<String, i64>> = w.fetch_mut("maps").unwrap().unwrap();
        maps.insert("..", &dots).unwrap();
        maps.insert(".", &dots).unwrap();

        // Each accessor down the way reaches its entry at its key.
        let inner = maps.get("..").unwrap().unwrap();
        assert_eq!(inner.get(".").unwrap().unwrap().get().unwrap(), 1);
        assert_eq!(inner.get("..").unwrap().unwrap().get().unwrap(), 2);

        let list: SeqMut<'_, BTreeMap<String, i64>> = w.fetch_mut("list").unwrap().unwrap();
        list.push(&dots).unwrap();
    }

    let maps = BTreeMap::from([
        (String::from("."), dots.clone()),
        (String::from(".."), dots.clone()),
        (String::from("b"), plain.clone()),
    ]);
    assert_eq!(w.load("maps").unwrap(), Some(maps));
    assert_eq!(w.load("list").unwrap(), Some(vec![plain, dots.clone()]));

    // Stored into a field of a file through its cursor: in one write with `access::store`, and write by write.
    let tags = VPath::root().child_name("tags");
    for (file, one_write) in [("drafted", true), ("written", false)] {
        w.store(file, &note(&[("a", 0), ("b", 0)])).unwrap();

        {
            let raw: Raw<'_> = w.fetch_mut(file).unwrap().unwrap();
            if one_write {
                access::store(&raw.writer, &tags, &dots).unwrap();
            } else {
                dots.store(&raw.writer, &tags).unwrap();
            }
        }

        let stored = Note {
            title: String::from("t"),
            tags:  dots.clone(),
        };
        assert_eq!(w.load::<Note>(file).unwrap(), Some(stored), "{file}");
    }
}

#[test]
fn the_path_of_an_entry_at_a_step_reads_it_but_no_index_column_may_read_it() {
    let db = ArborDb::create_in_memory().unwrap();
    let table = db.open_table("t").unwrap();

    {
        let w = table.write().unwrap();
        Place::Tags.store(&w, &[(".", 1), ("..", 2)]);
        w.commit().unwrap();
    }

    let r = table.read().unwrap();
    let tags = r.fetch::<ArborNote>("note").unwrap().unwrap().tags();

    for (key, n) in [(".", 1), ("..", 2)] {
        let path = tags.get(key).unwrap().unwrap().path().clone();

        // The path holds the key as one name, and reads the entry, but its text reads back as another path.
        assert_eq!(
            path.segments(),
            [Segment::Name("tags".into()), Segment::Name(key.into())]
        );
        assert_eq!(r.get("note", &path).unwrap(), Some(Scalar::I64(n)), "{key:?}");
        assert_ne!(VPath::parse(&path.to_string()).unwrap(), path, "{key:?}");

        // So the registry, which records each column as its text, could not read such a column back as itself.
        let def = IndexDef::new(
            String::from("by_tag"),
            String::from("*"),
            vec![IndexColumn::asc(path)],
            false,
        );

        assert!(
            matches!(table.create_index(&def), Err(AdbError::InvalidPath(_))),
            "{key:?}"
        );
        assert!(!table.has_index("by_tag").unwrap(), "{key:?}");
    }
}
