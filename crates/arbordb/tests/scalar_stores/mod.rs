//! Each way to store a scalar in a database, for the tests of the features that the database requires once it holds
//! one that ArborDb 1.0.0 cannot read, and of the bytes that it holds whatever the call that wrote them.

#![allow(dead_code)] // Each test file takes what it needs of them.

use std::{
    ops::{Bound, Range},
    path::{Path, PathBuf},
    sync::Arc,
};

use arbordb::{
    access::{self, Writer},
    data::{AIdentifiable, AMut, AValue, DocumentMut, IntervalMut, OptMut, Scalar, SetMut, TaggedMut},
    index::{IndexColumn, IndexDef},
    path::VPath,
    txn::WriteTxn,
    AData,
    ArborDb,
    Value,
};

use super::raw_tables::{contents, required_features};

/// A leaf that holds a text.
pub fn text(value: &str) -> Value {
    Value::Leaf(Scalar::Str(String::from(value)))
}

/// An object that holds the given fields.
pub fn object<const N: usize>(fields: [(&str, Value); N]) -> Value {
    Value::Node(fields.map(|(name, value)| (String::from(name), value)).into())
}

/// The path of a database that no file holds yet, in a folder of its own.
pub fn tmp_db() -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("db.redb");

    (dir, path)
}

/// Commits what `write` does in the table `t` of the database at `path`, created where there is none,
/// then closes it.
pub fn commit(path: &Path, write: impl FnOnce(&WriteTxn)) {
    let table = ArborDb::create(path).unwrap().open_table("t").unwrap();
    let w = table.write().unwrap();

    write(&w);
    w.commit().unwrap();
}

/// A value whose parts each take a scalar in another way, and which holds none that ArborDb 1.0.0 lacks:
/// the text `wide` takes `width` bytes.
pub fn readable(width: usize) -> Value {
    // One of them tells its length, or four of them in a database of the format of ArborDb 1.0.
    let length = if cfg!(arbordb_format_1) { 4 } else { 1 };

    object([
        ("narrow", text("x")),
        ("wide", text(&"x".repeat(width - length))),
        ("none", Value::Leaf(Scalar::Null)),
        ("list", Value::List(Vec::new())),
    ])
}

/// The part `name` of the value at `v`, for `w` to change in place.
fn part<'t>(w: &'t WriteTxn, name: &str) -> DocumentMut<'t> {
    let value: DocumentMut<'t> = w.fetch_mut("v").unwrap().unwrap();

    value.map().get(name).unwrap().unwrap()
}

/// An accessor that hands out the writer that it was given, for a type written by hand to store through.
pub struct Raw<'t> {
    /// The writer of the value.
    pub writer: Arc<dyn Writer + 't>,
    /// The path of the vnode that the accessor stands at.
    base:       VPath,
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

/// The writer of the value at `v`.
pub fn writer(w: &WriteTxn) -> Arc<dyn Writer + '_> {
    w.fetch_mut::<Raw<'_>>("v").unwrap().unwrap().writer
}

/// The path of the part `name` of a value.
pub fn at(name: &str) -> VPath {
    VPath::root().child_name(name)
}

/// A call that stores a scalar in the value at `v`, which [`readable`] is before.
pub type Store<T> = fn(&WriteTxn, scalar: &T);

/// The case of [`stores`] that patches the bytes of the scalar in place.
const IN_PLACE: &str = "over a leaf of its width";

/// Each way to store a scalar, by the name of its case.
pub fn stores<T: AData + AValue + Clone + Ord>() -> Vec<(&'static str, Store<T>)> {
    vec![
        ("a value", |w, scalar| w.store("v", scalar).unwrap()),
        ("in an option", |w, scalar| w.store("v", &Some(scalar.clone())).unwrap()),
        ("in a list", |w, scalar| {
            w.store("v", &vec![(1_i64, scalar.clone())]).unwrap();
        }),
        ("in a new file", |w, scalar| w.store("new/v", scalar).unwrap()),
        ("a dynamic value", |w, scalar| {
            w.store_value("v", &object([("held", Value::Leaf(scalar.to_scalar()))]))
                .unwrap();
        }),
        ("through a view", |w, scalar| {
            w.rooted("new").unwrap().store("v", scalar).unwrap();
        }),
        (IN_PLACE, |w, scalar| {
            part(w, "wide").leaf().set(&scalar.to_scalar()).unwrap();
        }),
        ("over a leaf of another width", |w, scalar| {
            part(w, "narrow").leaf().set(&scalar.to_scalar()).unwrap();
        }),
        ("over a leaf, whatever it held", |w, scalar| {
            part(w, "narrow").set(&Value::Leaf(scalar.to_scalar())).unwrap();
        }),
        ("in a container over a leaf", |w, scalar| {
            part(w, "narrow")
                .set(&Value::List(vec![Value::Leaf(scalar.to_scalar())]))
                .unwrap();
        }),
        ("in an option through its accessor", |w, scalar| {
            let value: DocumentMut<'_> = w.fetch_mut("v").unwrap().unwrap();
            let none: OptMut<'_, T> = OptMut::open(writer(w), value.path().child_name("none"));
            none.set(Some(scalar)).unwrap();
        }),
        ("at the bounds of a range through its accessor", |w, scalar| {
            let range: IntervalMut<'_, Range<T>> = IntervalMut::open(writer(w), at("none"));
            range.set(&(scalar.clone()..scalar.clone())).unwrap();
        }),
        ("in a variant through its accessor", |w, scalar| {
            let bound: TaggedMut<'_, Bound<T>> = TaggedMut::open(writer(w), at("none"));
            bound.set(&Bound::Included(scalar.clone())).unwrap();
        }),
        ("in a new entry of a map", |w, scalar| {
            let value: DocumentMut<'_> = w.fetch_mut("v").unwrap().unwrap();
            value.map().insert("held", &Value::Leaf(scalar.to_scalar())).unwrap();
        }),
        ("pushed on a list", |w, scalar| {
            part(w, "list").list().push(&Value::Leaf(scalar.to_scalar())).unwrap();
        }),
        ("inserted in a set", |w, scalar| {
            let set: SetMut<'_, T> = SetMut::open(writer(w), at("list"));
            assert!(set.insert(scalar).unwrap());
        }),
        ("a value stored through a writer, write by write", |w, scalar| {
            scalar.store(&writer(w), &at("narrow")).unwrap();
        }),
        (
            "a value stored through a writer in one write, over a leaf of its width",
            |w, scalar| {
                access::store(&writer(w), &at("wide"), scalar).unwrap();
            },
        ),
        (
            "a value stored through a writer in one write, over a leaf of another width",
            |w, scalar| {
                access::store(&writer(w), &at("narrow"), scalar).unwrap();
            },
        ),
        (
            "a value stored through a writer in one write, in a container",
            |w, scalar| {
                access::store(&writer(w), &at("list"), &vec![Some(scalar.clone())]).unwrap();
            },
        ),
    ]
}

/// The size of the entry of the value at `v`, in the database at `path`.
fn size_of_v(path: &Path) -> usize {
    contents(path)["t"].values().map(Vec::len).max().unwrap()
}

/// Asserts that a database requires `feature` from the first commit that stores `scalar`, of `width` bytes past its
/// tag, whatever the call that does, and whatever the indexes of the table, which has the call take another way;
/// and that `other`, another scalar of its type, changes nothing more in its metadata.
#[track_caller]
pub fn assert_required_once_stored<T: AData + AValue + Clone + Ord>(
    feature: &str,
    scalar: &T,
    width: usize,
    other: &T,
) {
    for index in [None, Some(false), Some(true)] {
        for (case, store) in stores::<T>() {
            let kind = scalar.to_scalar();
            let case = format!("{kind:?}, {case}, index: {index:?}");
            let (_dir, path) = tmp_db();
            commit(&path, |w| w.store_value("v", &readable(width)).unwrap());

            if let Some(unique) = index {
                let table = ArborDb::open(&path).unwrap().open_table("t").unwrap();
                let columns = vec![IndexColumn::asc(at("held"))];
                let by_held = IndexDef::new(String::from("by_held"), String::from("**"), columns, unique);
                table.create_index(&by_held).unwrap();
            }
            let before = required_features(&path);
            let size = size_of_v(&path);
            assert!(!before.iter().any(|name| name == feature), "{case}");

            // A transaction that stores one, and never commits, leaves no trace of it.
            {
                let table = ArborDb::open(&path).unwrap().open_table("t").unwrap();
                store(&table.write().unwrap(), scalar);
            }
            assert_eq!(required_features(&path), before, "{case}");

            commit(&path, |w| store(w, scalar));
            assert_eq!(
                required_features(&path),
                [before, vec![String::from(feature)]].concat(),
                "{case}"
            );

            // The width is right: the scalar takes the place of the text, byte for byte.
            if case.contains(IN_PLACE) {
                assert_eq!(size_of_v(&path), size, "{case}");
            }

            // This release opens the file all the same, and records the feature once.
            let recorded = contents(&path);
            commit(&path, |w| w.store("other", other).unwrap());
            assert_eq!(contents(&path)["$metadata"], recorded["$metadata"], "{case}");
        }
    }
}
