//! A foreign key ([`FKey`]): the link that a value holds to another one of its database.
//!
//! - It is stored as one scalar, wherever a type holds it, and may lead to a value of the type that holds it.
//! - A `None`, a text or a key is no link.
//! - A column of an index reads it: the values that link to one are found by the link.
//! - A database requires the feature `foreign-keys` from the first commit that stores one, whatever the call that does,
//!   and records nothing before.

mod raw_tables;

use std::{
    assert_matches,
    collections::{BTreeMap, BTreeSet},
    fmt::Debug,
    path::{Path, PathBuf},
    sync::Arc,
};

use uuid::Uuid;

use arbordb::{
    access::{self, Writer},
    data::{encodes_as_stored, AIdentifiable, AMut, AValue, DocumentMut, Leaf, OptMut, Scalar, SetMut},
    export::{JsonExporter, YamlExporter},
    index::{IndexColumn, IndexDef},
    path::VPath,
    txn::WriteTxn,
    AData,
    AKey,
    AdbError,
    ArborDb,
    FKey,
    Table,
    Value,
};

use raw_tables::{contents, required_features};

/// The feature that a database which holds a link requires.
const FOREIGN_KEYS: &str = "foreign-keys";

/// An empty table of a new database.
fn table() -> Table {
    ArborDb::create_in_memory().unwrap().open_table("t").unwrap()
}

/// The link to what has the key `key` in the table `table`.
fn link<T>(table: &str, key: u128) -> FKey<T> {
    format!("fkey:{table}:{}", Uuid::from_u128(key)).parse().unwrap()
}

/// The leaf that stores a link.
fn leaf<T>(link: &FKey<T>) -> Value {
    Value::Leaf(link.to_scalar())
}

/// A leaf that holds a text.
fn text(value: &str) -> Value {
    Value::Leaf(Scalar::Str(String::from(value)))
}

/// An object that holds the given fields.
fn object<const N: usize>(fields: [(&str, Value); N]) -> Value {
    Value::Node(BTreeMap::from(fields.map(|(name, value)| (String::from(name), value))))
}

/// Asserts that `typed` is stored as `value`, by its `store` and by the bytes that it writes straight away,
/// and that it loads back.
#[track_caller]
fn assert_round_trips<T: AData + Debug + PartialEq>(w: &WriteTxn, typed: T, value: &Value) {
    w.store("v", &typed).unwrap();

    assert_eq!(w.load_value("v").unwrap().as_ref(), Some(value));
    assert!(encodes_as_stored(&typed).unwrap(), "{typed:?}");
    assert_eq!(w.load("v").unwrap(), Some(typed));
}

#[test]
fn a_link_is_stored_as_one_scalar_wherever_a_type_holds_it() {
    let table = table();
    let w = table.write().unwrap();
    let (bob, rex) = (link::<String>("users", 7), link::<String>("$table-12", 1));

    assert_round_trips(&w, bob.clone(), &leaf(&bob));
    assert_round_trips(&w, Box::new(bob.clone()), &leaf(&bob));
    assert_round_trips(&w, Some(bob.clone()), &leaf(&bob));
    assert_round_trips(&w, None::<FKey<String>>, &Value::Leaf(Scalar::Null));
    assert_round_trips(
        &w,
        vec![Some(rex.clone()), None, Some(bob.clone())],
        &Value::List(vec![leaf(&rex), Value::Leaf(Scalar::Null), leaf(&bob)]),
    );

    // A set holds its links in their order: by table, then by key.
    assert_round_trips(
        &w,
        BTreeSet::from([bob.clone(), link("users", 6), rex.clone()]),
        &Value::List(vec![leaf(&rex), leaf(&link::<String>("users", 6)), leaf(&bob)]),
    );

    // The key of a map is a name, as for any other type: the text of the link.
    assert_round_trips(
        &w,
        BTreeMap::from([(bob.clone(), rex.clone())]),
        &object([(&bob.to_string(), leaf(&rex))]),
    );

    // Its scalar tells nothing of the type that it leads to.
    let cast = BTreeMap::from([(bob.cast::<u8>(), rex.cast::<Value>())]);
    assert_eq!(w.load("v").unwrap(), Some(cast));

    w.store("v", &rex).unwrap();
    let read: Leaf<'_, FKey<String>> = w.fetch("v").unwrap().unwrap();
    assert_eq!(read.get().unwrap(), rex);
}

#[test]
fn a_none_a_text_and_a_key_are_no_link() {
    let table = table();
    let w = table.write().unwrap();
    let bob = link::<String>("users", 7);

    for (stored, found) in [
        (Scalar::Null, "null"),
        (Scalar::Str(bob.to_string()), "str"),
        (AKey::from(7_u128).to_scalar(), "uuid"),
    ] {
        w.store("v", &stored).unwrap();

        assert_matches!(
            w.load::<FKey>("v"),
            Err(AdbError::TypeMismatch { expected: "fkey", found: other }) if other == found
        );
    }

    // Nor does a link load as anything else.
    w.store("v", &bob).unwrap();
    assert_matches!(
        w.load::<String>("v"),
        Err(AdbError::TypeMismatch {
            found: "fkey",
            ..
        })
    );
    assert_matches!(
        w.load::<Uuid>("v"),
        Err(AdbError::TypeMismatch {
            found: "fkey",
            ..
        })
    );

    // It needs a leaf, and one that is there.
    w.store("v", &vec![bob]).unwrap();
    assert_matches!(w.load::<FKey>("v"), Err(AdbError::UnexpectedNode { .. }));
}

#[test]
fn an_export_tells_a_link_by_its_text() {
    let (bob, rex) = (link::<Value>("users", 7), link::<Value>("pets", 1));
    let pet = object([("owner", leaf(&bob)), (&rex.to_string(), leaf(&rex))]);

    let bob = "fkey:users:00000000-0000-0000-0000-000000000007";
    let rex = "fkey:pets:00000000-0000-0000-0000-000000000001";
    assert_eq!(
        pet.export_to_json("", None).unwrap(),
        format!(r#"{{"{rex}":"{rex}","owner":"{bob}"}}"#)
    );
    assert_eq!(
        pet.export_to_yaml("").unwrap().trim_end(),
        format!("\"{rex}\": \"{rex}\"\n\"owner\": \"{bob}\"")
    );
}

/// The index `by_owner` of the values that `pattern` selects, on what each holds at `owner`.
fn by_owner(pattern: &str, unique: bool) -> IndexDef {
    let columns = vec![IndexColumn::asc(VPath::root().child_name("owner"))];

    IndexDef::new(String::from("by_owner"), String::from(pattern), columns, unique)
}

/// A pet, which holds a link to its owner, if it has one.
fn pet(owner: Option<&FKey>) -> BTreeMap<String, Option<FKey>> {
    BTreeMap::from([(String::from("owner"), owner.cloned())])
}

#[test]
fn an_index_finds_the_values_that_link_to_one() {
    let table = table();
    let (ann, bob) = (link::<Value>("users", 6), link::<Value>("users", 7));

    // One stored before the index is found as those stored after it are.
    let w = table.write().unwrap();
    w.store("pets/rex", &pet(Some(&bob))).unwrap();
    w.commit().unwrap();
    table.create_index(&by_owner("pets/*", false)).unwrap();

    let w = table.write().unwrap();
    w.store("pets/kim", &pet(Some(&ann))).unwrap();
    w.store("pets/max", &pet(Some(&bob))).unwrap();
    w.store("pets/zoe", &pet(None)).unwrap();
    // The same key, in another table, is that of another value.
    w.store("pets/sam", &pet(Some(&link("people", 7)))).unwrap();
    w.commit().unwrap();

    let r = table.read().unwrap();
    let found = |owner: Scalar| {
        let paths = r.query("by_owner").prefixed(&[owner]).run_paths().unwrap();

        paths.iter().map(ToString::to_string).collect::<BTreeSet<_>>()
    };
    let paths = |names: &[&str]| names.iter().map(|name| format!("pets/{name}")).collect::<BTreeSet<_>>();

    assert_eq!(found(bob.to_scalar()), paths(&["max", "rex"]));
    assert_eq!(found(ann.to_scalar()), paths(&["kim"]));
    assert_eq!(found(Scalar::Null), paths(&["zoe"]));
    assert_eq!(found(Scalar::Str(bob.to_string())), paths(&[]));

    // The column reads back as the link, in the order of the tables, then of the keys: a range of links holds no Null.
    let columns: Vec<Scalar> = r
        .query("by_owner")
        .range(link::<Value>("people", 0).to_scalar()..)
        .run_entries()
        .unwrap()
        .into_iter()
        .map(|entry| entry.columns()[0].clone())
        .collect();
    assert_eq!(columns, [&link("people", 7), &ann, &bob, &bob].map(AValue::to_scalar));

    // An edit in place moves the value in the index.
    drop(r);
    let w = table.write().unwrap();
    {
        let rex: DocumentMut<'_> = w.fetch_mut("pets/rex").unwrap().unwrap();
        rex.map()
            .get("owner")
            .unwrap()
            .unwrap()
            .leaf()
            .set(&ann.to_scalar())
            .unwrap();
    }
    assert_eq!(w.find::<Value>("by_owner", &[ann.to_scalar()]).unwrap().len(), 2);
    assert_eq!(w.find::<Value>("by_owner", &[bob.to_scalar()]).unwrap().len(), 1);
    w.commit().unwrap();

    assert!(table.check_index("by_owner").unwrap().is_sound());
}

/// A database in a file of its own, in the table `t` of which nothing was ever stored.
fn tmp_db() -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("db.redb");

    (dir, path)
}

/// Commits what `write` does in the table `t` of the database at `path`, created where there is none,
/// then closes it.
fn commit(path: &Path, write: impl FnOnce(&WriteTxn)) {
    let table = ArborDb::create(path).unwrap().open_table("t").unwrap();
    let w = table.write().unwrap();

    write(&w);
    w.commit().unwrap();
}

/// Whether the database at `path` requires what reads a link.
fn requires_links(path: &Path) -> bool {
    required_features(path).iter().any(|feature| feature == FOREIGN_KEYS)
}

/// A value whose parts each take a link in another way, and which holds none:
/// the text `wide` takes as many bytes as a link to a value of the table `users` does.
fn linkless() -> Value {
    object([
        ("narrow", text("x")),
        ("wide", text(&"x".repeat(21))),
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
struct Raw<'t> {
    writer: Arc<dyn Writer + 't>,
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

/// The writer of the value at `v`.
fn writer(w: &WriteTxn) -> Arc<dyn Writer + '_> {
    w.fetch_mut::<Raw<'_>>("v").unwrap().unwrap().writer
}

/// The path of the part `name` of a value.
fn at(name: &str) -> VPath {
    VPath::root().child_name(name)
}

/// A call that stores a link to `bob` in the value at `v`, which [`linkless`] is before.
type Store = fn(&WriteTxn, bob: &FKey);

/// Each way to store a link, by the name of its case.
const STORES: &[(&str, Store)] = &[
    ("a value", |w, bob| w.store("v", bob).unwrap()),
    ("in an option", |w, bob| w.store("v", &Some(bob.clone())).unwrap()),
    ("in a list", |w, bob| w.store("v", &vec![(1_i64, bob.clone())]).unwrap()),
    ("in a new file", |w, bob| w.store("new/v", bob).unwrap()),
    ("a dynamic value", |w, bob| {
        w.store_value("v", &object([("owner", leaf(bob))])).unwrap();
    }),
    ("through a view", |w, bob| {
        w.rooted("new").unwrap().store("v", bob).unwrap();
    }),
    ("over a leaf of its width", |w, bob| {
        part(w, "wide").leaf().set(&bob.to_scalar()).unwrap();
    }),
    ("over a leaf of another width", |w, bob| {
        part(w, "narrow").leaf().set(&bob.to_scalar()).unwrap();
    }),
    ("over a leaf, whatever it held", |w, bob| {
        part(w, "narrow").set(&leaf(bob)).unwrap();
    }),
    ("in a container over a leaf", |w, bob| {
        part(w, "narrow").set(&Value::List(vec![leaf(bob)])).unwrap();
    }),
    ("in an option through its accessor", |w, bob| {
        let value: DocumentMut<'_> = w.fetch_mut("v").unwrap().unwrap();
        let none: OptMut<'_, FKey> = OptMut::open(writer(w), value.path().child_name("none"));
        none.set(Some(bob)).unwrap();
    }),
    ("in a new entry of a map", |w, bob| {
        let value: DocumentMut<'_> = w.fetch_mut("v").unwrap().unwrap();
        value.map().insert("owner", &leaf(bob)).unwrap();
    }),
    ("pushed on a list", |w, bob| {
        part(w, "list").list().push(&leaf(bob)).unwrap();
    }),
    ("inserted in a set", |w, bob| {
        let set: SetMut<'_, FKey> = SetMut::open(writer(w), at("list"));
        assert!(set.insert(bob).unwrap());
    }),
    ("a value stored through a writer, write by write", |w, bob| {
        bob.store(&writer(w), &at("narrow")).unwrap();
    }),
    (
        "a value stored through a writer in one write, over a leaf of its width",
        |w, bob| {
            access::store(&writer(w), &at("wide"), bob).unwrap();
        },
    ),
    (
        "a value stored through a writer in one write, over a leaf of another width",
        |w, bob| {
            access::store(&writer(w), &at("narrow"), bob).unwrap();
        },
    ),
    (
        "a value stored through a writer in one write, in a container",
        |w, bob| {
            access::store(&writer(w), &at("list"), &vec![Some(bob.clone())]).unwrap();
        },
    ),
];

#[test]
fn a_database_requires_foreign_keys_from_the_first_commit_that_stores_a_link() {
    let bob = link("users", 7);

    // Whatever the call, and whatever the indexes of the table, which has the call take another way.
    for index in [None, Some(false), Some(true)] {
        for (case, store) in STORES {
            let case = format!("{case}, index: {index:?}");
            let (_dir, path) = tmp_db();
            commit(&path, |w| w.store_value("v", &linkless()).unwrap());

            if let Some(unique) = index {
                let table = ArborDb::open(&path).unwrap().open_table("t").unwrap();
                table.create_index(&by_owner("**", unique)).unwrap();
            }
            let before = required_features(&path);
            assert!(!requires_links(&path), "{case}");

            // A transaction that stores one, and never commits, leaves no trace of it.
            {
                let table = ArborDb::open(&path).unwrap().open_table("t").unwrap();
                store(&table.write().unwrap(), &bob);
            }
            assert_eq!(required_features(&path), before, "{case}");

            commit(&path, |w| store(w, &bob));
            assert_eq!(
                required_features(&path),
                [before, vec![String::from(FOREIGN_KEYS)]].concat(),
                "{case}"
            );

            // This release opens the file all the same, and records the feature once.
            let recorded = contents(&path);
            commit(&path, |w| w.store("other", &link::<Value>("users", 8)).unwrap());
            assert_eq!(contents(&path)["$metadata"], recorded["$metadata"], "{case}");
        }
    }
}

#[test]
fn a_database_that_stores_no_link_requires_nothing_for_them() {
    let bob = link::<Value>("users", 7);
    let (_dir, path) = tmp_db();

    commit(&path, |w| {
        w.store_value("v", &linkless()).unwrap();

        // The text of a link is a text, as a value or as the key of a map.
        w.store("text", &bob.to_string()).unwrap();
        w.store("keys", &BTreeMap::from([(bob.clone(), 1_i64)])).unwrap();
        #[cfg(feature = "serde")]
        w.store_serde_value("serde", &bob).unwrap();

        // A write that is refused stores no link, whatever the call: here, the value has no room for it.
        let writer = writer(w);
        for at in [at("narrow").child_name("x"), at("list").child_index(1)] {
            assert!(bob.store(&writer, &at).is_err());
            assert!(access::store(&writer, &at, &bob).is_err());
        }
        assert!(w.store("v/below", &bob).is_err());
    });
    assert_eq!(required_features(&path), Vec::<String>::new());

    // Nor does one that a unique index refuses, which is taken back whole.
    let columns = vec![IndexColumn::asc(at("name"))];
    let by_name = IndexDef::new(String::from("by_name"), String::from("named/*"), columns, true);
    let table = ArborDb::open(&path).unwrap().open_table("t").unwrap();
    table.create_index(&by_name).unwrap();

    let w = table.write().unwrap();
    let ann = |owner| object([("name", text("ann")), ("owner", owner)]);
    w.store_value("named/1", &ann(Value::Leaf(Scalar::Null))).unwrap();
    w.store_value("named/2", &object([])).unwrap();
    {
        let value: DocumentMut<'_> = w.fetch_mut("named/2").unwrap().unwrap();
        assert_matches!(value.set(&ann(leaf(&bob))), Err(AdbError::UniqueViolation { .. }));

        let raw: Raw<'_> = w.fetch_mut("named/2").unwrap().unwrap();
        let refused = access::store(&raw.writer, &VPath::root(), &ann(leaf(&bob)));
        assert_matches!(refused, Err(AdbError::UniqueViolation { .. }));
    }
    let refused = w.store("named/3", &ann(leaf(&bob)));
    assert_matches!(refused, Err(AdbError::UniqueViolation { .. }));
    w.commit().unwrap();
    drop(table);

    assert!(!requires_links(&path), "{:?}", required_features(&path));
}

/// The types that the derive reads, whose fields are links.
#[cfg(feature = "derive")]
mod derived {
    use super::*;

    /// A person, who may be linked to others: a field of the type itself would have no size, or hold a copy.
    #[derive(AData, Clone, Debug, PartialEq)]
    #[arbor(index(name = "by_boss", columns(boss, name)))]
    struct Person {
        name:    String,
        boss:    Option<FKey<Person>>,
        friends: Vec<FKey<Self>>,
    }

    /// A person with no friend.
    fn person(name: &str, boss: Option<&FKey<Person>>) -> Person {
        Person {
            name:    String::from(name),
            boss:    boss.cloned(),
            friends: Vec::new(),
        }
    }

    /// A type of the program, of which a database stores nothing.
    struct Unstored;

    /// What tells of a value of any type: its bound asks nothing of it, since a link holds no value.
    #[derive(AData, Debug, PartialEq)]
    #[arbor(bound = "")]
    struct Note<T> {
        about: FKey<T>,
        text:  String,
    }

    /// A person, or the link to one.
    #[derive(AData, Debug, PartialEq)]
    #[arbor(untagged)]
    enum Guest {
        Known(FKey<Person>),
        New(Person),
    }

    #[test]
    fn a_type_links_to_values_of_itself() {
        let table = table();
        table.create_indexes::<Person>("people/*").unwrap();

        let (ann, bob) = (link("t", 1), link("t", 2));
        let w = table.write().unwrap();
        assert_round_trips(
            &w,
            Person {
                friends: vec![bob.clone(), ann.clone()],
                ..person("Kim", Some(&ann))
            },
            &object([
                ("name", text("Kim")),
                ("boss", leaf(&ann)),
                ("friends", Value::List(vec![leaf(&bob), leaf(&ann)])),
            ]),
        );

        for (name, boss) in [("Rex", &ann), ("Max", &bob), ("Kim", &ann)] {
            w.store(format!("people/{name}"), &person(name, Some(boss))).unwrap();
        }
        w.store("people/Ann", &person("Ann", None)).unwrap();

        let names = |boss: Scalar| {
            let found: Vec<Person> = w.find("by_boss", &[boss]).unwrap();

            found.into_iter().map(|person| person.name).collect::<Vec<_>>()
        };
        assert_eq!(names(ann.to_scalar()), ["Kim", "Rex"]);
        assert_eq!(names(None::<FKey>.to_scalar()), ["Ann"]);

        // Its accessors read and change a link as any other field.
        {
            let rex: ArborPersonMut<'_> = w.fetch_mut("people/Rex").unwrap().unwrap();
            rex.boss_mut().set(Some(&bob)).unwrap();
            rex.friends_mut().push(&ann).unwrap();
        }
        assert_eq!(names(ann.to_scalar()), ["Kim"]);
        assert_eq!(names(bob.to_scalar()), ["Max", "Rex"]);

        let rex: ArborPerson<'_> = w.fetch("people/Rex").unwrap().unwrap();
        assert_eq!(rex.boss().get().unwrap().unwrap().get().unwrap(), bob);
        assert_eq!(rex.friends().get(0).unwrap().unwrap().get().unwrap(), ann);
    }

    #[test]
    fn a_link_asks_nothing_of_the_type_that_it_leads_to() {
        let table = table();
        let w = table.write().unwrap();
        let about = link::<Unstored>("users", 7);

        w.store(
            "v",
            &Note {
                about: about.clone(),
                text:  String::from("late"),
            },
        )
        .unwrap();

        let note: Note<Unstored> = w.load("v").unwrap().unwrap();
        assert!(note.about == about && note.text == "late");
        assert_eq!(format!("{:?}", note.about), format!("{:?}", about.cast::<Value>()));
    }

    #[test]
    fn an_untagged_enum_tells_a_link_from_the_value_that_another_one_holds() {
        let table = table();
        let w = table.write().unwrap();
        let bob = link("people", 2);

        assert_round_trips(&w, Guest::Known(bob.clone()), &leaf(&bob));
        assert_round_trips(
            &w,
            Guest::New(person("Zoe", Some(&bob))),
            &object([
                ("name", text("Zoe")),
                ("boss", leaf(&bob)),
                ("friends", Value::List(Vec::new())),
            ]),
        );
    }
}
