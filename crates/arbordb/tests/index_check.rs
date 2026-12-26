//! The check of an index against the data that it covers, and its repair.
//!
//! [`Table::check_index`] compares the entries of an index with those that the data implies,
//! one for each entity that the pattern of the index selects, and names each entity out of step by its path.
//! [`Table::repair_index`] brings the index in step: it then holds what its creation over the same data gives it.
//!
//! No operation of this release is meant to leave an index out of step.
//! Each test so makes the damage itself, through redb alone, while no one has the database open:
//! it writes the rows of `$index`, or puts the registry of the indexes aside while a transaction writes values,
//! which then reach no index, as those of some operations of ArborDb 1.0 did.

use arbordb::{
    data::{MapMut, Scalar},
    index::{IndexColumn, IndexDef, IndexReport, Nulls, StaleEntry},
    path::{APath, VPath},
    txn::WriteTxn,
    AKey,
    AdbError,
    ArborDb,
    Table,
};

use redb::{Database, Key, ReadableDatabase, ReadableTable, TableDefinition, TableHandle, Value};
use tempfile::TempDir;

use std::{assert_matches, collections::BTreeMap, path::PathBuf};

/// A user: an age, which the indexes key, unless it has none.
type User = BTreeMap<String, i64>;

/// The rows of the raw index table, each key beside its value, in key order.
type Rows = Vec<(Vec<u8>, Vec<u8>)>;

/// The pattern of the indexed users.
const USERS: &str = "users/*";

/// The table `t`, as the raw engine sees it: the entry of each a-node, by its key.
const DATA: TableDefinition<u128, &[u8]> = TableDefinition::new("t");

/// The shared index table, as the raw engine sees it: the id of an index starts the key of each of its rows.
const INDEX: TableDefinition<&[u8], &[u8]> = TableDefinition::new("$index");

/// The reserved metadata table, as the raw engine sees it.
const METADATA: TableDefinition<&str, &[u8]> = TableDefinition::new("$metadata");

/// The record of [`METADATA`] that registers the indexes.
const REGISTRY: &str = "index_registry";

/// The record of [`METADATA`] that lists the features that the file requires.
const REQUIREMENTS: &str = "requirements";

fn user(age: i64) -> User {
    BTreeMap::from([(String::from("age"), age)])
}

/// An index of the users by their age.
fn by_age(unique: bool) -> IndexDef {
    let columns = vec![IndexColumn::asc(VPath::root().child_name("age"))];

    IndexDef::new(String::from("by_age"), String::from(USERS), columns, unique)
}

/// Each form of index that keys its entries in a way of its own, beside its name.
fn forms() -> [(&'static str, IndexDef); 3] {
    [
        ("not unique", by_age(false)),
        ("unique", by_age(true)),
        (
            "unique, `Null`s not distinct",
            by_age(true).with_nulls(Nulls::NotDistinct),
        ),
    ]
}

/// The key of the child `name` of a directory, from its entry: a byte that tells a directory, then a count,
/// then the offset and the length of the name of each child, and its key.
fn child(entry: &[u8], name: &str) -> u128 {
    let children = &entry[1..];
    let u32_at = |at: usize| u32::from_be_bytes(children[at..at + 4].try_into().unwrap()) as usize;

    (0..u32_at(0))
        .map(|n| 4 + 24 * n)
        .find(|&at| &children[u32_at(at)..][..u32_at(at + 4)] == name.as_bytes())
        .map(|at| u128::from_be_bytes(children[at + 8..at + 24].try_into().unwrap()))
        .expect("the directory has a child of that name")
}

/// A database in a file of its own, whose table `t` a test damages while no one has it open.
struct Stored {
    /// The path of the file.
    path: PathBuf,
    /// Its folder, removed with it.
    _dir: TempDir,
}

impl Stored {
    /// A database whose table `t` has the indexes `defs`, over three users, `ann` (30), `bob` (40) and `cid` (50),
    /// and holds `archive/fay` (60) besides, which their pattern does not select.
    fn new(defs: &[IndexDef]) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("db.redb");

        let table = ArborDb::create(&path).unwrap().open_table("t").unwrap();
        for def in defs {
            table.create_index(def).unwrap();
        }

        let w = table.write().unwrap();
        for (path, age) in [
            ("users/ann", 30),
            ("users/bob", 40),
            ("users/cid", 50),
            ("archive/fay", 60),
        ] {
            w.store(path, &user(age)).unwrap();
        }
        w.commit().unwrap();

        Self {
            path,
            _dir: dir,
        }
    }

    /// The table `t`, which holds the database open.
    fn table(&self) -> Table {
        ArborDb::open(&self.path).unwrap().open_table("t").unwrap()
    }

    /// Runs `edit` on the raw table `def`, and commits it.
    fn raw<K, V, T>(&self, def: TableDefinition<'_, K, V>, edit: impl FnOnce(&mut redb::Table<'_, K, V>) -> T) -> T
    where
        K: Key + 'static,
        V: Value + 'static, {
        let db = Database::open(&self.path).unwrap();
        let txn = db.begin_write().unwrap();
        let edited = edit(&mut txn.open_table(def).unwrap());
        txn.commit().unwrap();

        edited
    }

    /// Runs `edit` in a transaction of the table `t`, and commits it,
    /// with the registry of the indexes put aside meanwhile, so that it reaches none of them.
    fn behind_the_index(&self, edit: impl FnOnce(&WriteTxn)) {
        let registry = self.record(REGISTRY);
        self.raw(METADATA, |meta| meta.remove(REGISTRY).map(drop)).unwrap();

        let w = self.table().write().unwrap();
        edit(&w);
        w.commit().unwrap();

        self.raw(METADATA, |meta| meta.insert(REGISTRY, registry.as_slice()).map(drop))
            .unwrap();
    }

    /// The rows of every index.
    fn rows(&self) -> Rows {
        let db = Database::open(&self.path).unwrap();
        let index = db.begin_read().unwrap().open_table(INDEX).unwrap();

        index
            .iter()
            .unwrap()
            .map(|row| {
                let (key, value) = row.unwrap();

                (key.value().to_vec(), value.value().to_vec())
            })
            .collect()
    }

    /// The record `name` of the metadata table, or nothing where it holds none.
    fn record(&self, name: &str) -> Vec<u8> {
        let db = Database::open(&self.path).unwrap();
        let meta = db.begin_read().unwrap().open_table(METADATA).unwrap();
        let record = meta.get(name).unwrap();

        record.map(|record| record.value().to_vec()).unwrap_or_default()
    }

    /// Loses the raw table `table`, as only a program that writes the file through redb could.
    fn lose(&self, table: impl TableHandle) {
        let db = Database::open(&self.path).unwrap();
        let txn = db.begin_write().unwrap();
        assert!(txn.delete_table(table).unwrap());
        txn.commit().unwrap();
    }

    /// The key of the a-node at `path`, as the directories lead to it.
    fn akey(&self, path: &str) -> AKey {
        let db = Database::open(&self.path).unwrap();
        let data = db.begin_read().unwrap().open_table(DATA).unwrap();

        let mut akey = u128::from(AKey::ROOT);
        for name in path.split('/') {
            akey = child(data.get(akey).unwrap().unwrap().value(), name);
        }

        AKey::from(akey)
    }

    /// Takes the row that leads to the entity at `path` out of the index table, and returns it.
    fn take_row(&self, path: &str) -> (Vec<u8>, Vec<u8>) {
        let akey = self.akey(path).into_bytes();
        let (key, value) = self
            .rows()
            .into_iter()
            .find(|(key, value)| key.ends_with(&akey) || *value == akey)
            .expect("a row leads to the entity");

        self.raw(INDEX, |index| index.remove(key.as_slice()).map(drop)).unwrap();

        (key, value)
    }

    /// Puts a row in the index table.
    fn put_row(&self, key: &[u8], value: &[u8]) {
        self.raw(INDEX, |index| index.insert(key, value).map(drop)).unwrap();
    }

    /// Repairs `by_age`, and returns the report of the repair.
    /// The index keeps its id and its definition, is then sound,
    /// and holds the entries that its creation over the same data gives it, once it is created anew.
    #[track_caller]
    fn assert_repaired(&self, what: &str) -> IndexReport {
        let registry = self.record(REGISTRY);

        let (repaired, def) = {
            let table = self.table();
            let repaired = table.repair_index("by_age").unwrap();
            assert!(table.check_index("by_age").unwrap().is_sound(), "{what}");

            (repaired, table.index_def("by_age").unwrap().unwrap())
        };

        assert_eq!(self.record(REGISTRY), registry, "{what}");

        let rows = self.rows();
        {
            let table = self.table();
            assert!(table.delete_index("by_age").unwrap());
            table.create_index(&def).unwrap();
        }

        assert_eq!(entries(&rows), entries(&self.rows()), "{what}");

        repaired
    }
}

/// `rows`, those of one index, without the id that starts the key of each: what its definition and its data make.
fn entries(rows: &Rows) -> Vec<(&[u8], &[u8])> {
    assert!(rows.iter().all(|(key, _)| key[..4] == rows[0].0[..4]), "one index");

    rows.iter().map(|(key, value)| (&key[4..], value.as_slice())).collect()
}

/// What a report tells, each list as the texts of its paths.
#[derive(Debug, Default, PartialEq)]
struct Findings {
    /// The entities with no entry.
    missing: Vec<String>,
    /// The entity of each stale entry, or `None` where the pattern of the index selects none.
    stale:   Vec<Option<String>>,
    /// The entities that hold each shared key.
    shared:  Vec<Vec<String>>,
}

impl Findings {
    fn of(report: &IndexReport) -> Self {
        let texts = |paths: &[APath]| paths.iter().map(APath::to_string).collect::<Vec<_>>();

        Self {
            missing: texts(report.missing()),
            stale:   report
                .stale()
                .iter()
                .map(|entry| entry.path().map(APath::to_string))
                .collect(),
            shared:  report.shared().iter().map(|key| texts(key.entities())).collect(),
        }
    }

    /// The findings on an index of the users: those with no entry, then the stale entries,
    /// each by the name of its user, or by an empty one where its entity is none of the users.
    fn new(missing: &[&str], stale: &[&str]) -> Self {
        let user = |name: &&str| format!("users/{name}");

        Self {
            missing: missing.iter().map(user).collect(),
            stale:   stale
                .iter()
                .map(|name| (!name.is_empty()).then(|| user(name)))
                .collect(),
            shared:  Vec::new(),
        }
    }

    /// These findings, with the keys that the users of each list of `shared` hold.
    fn with_shared(mut self, shared: &[&[&str]]) -> Self {
        self.shared = shared
            .iter()
            .map(|names| names.iter().map(|name| format!("users/{name}")).collect())
            .collect();

        self
    }
}

#[test]
fn an_index_that_every_operation_keeps_in_step_reports_nothing() {
    for (form, def) in forms() {
        let stored = Stored::new(&[def]);

        {
            let table = stored.table();

            // Each operation on an indexed table, one `Null` at a time: the strictest form admits a single one.
            let w = table.write().unwrap();
            let edit = |path: &str| w.fetch_mut::<MapMut<'_, i64>>(path).unwrap().unwrap();

            w.store("users/ann", &user(31)).unwrap();
            edit("users/bob").insert("age", &41).unwrap();
            assert!(edit("users/cid").remove("age").unwrap());
            w.cp("archive/fay", "users/fay").unwrap();
            w.mv("users/cid", "archive/cid").unwrap();
            w.mkdir("users/team").unwrap();
            w.mv("users/ann", "users/zoe").unwrap();
            assert!(w.rm("users/bob").unwrap());
            w.commit().unwrap();

            let report = table.check_index("by_age").unwrap();
            assert_eq!(report.index(), "by_age");
            assert_eq!(Findings::of(&report), Findings::default(), "{form}");
            assert!(report.is_sound(), "{form}");
        }

        // A repair finds nothing either, and leaves every row as it was.
        let rows = stored.rows();
        assert_eq!(rows.len(), 3, "{form}: fay, team and zoe");

        assert!(stored.table().repair_index("by_age").unwrap().is_sound(), "{form}");
        assert_eq!(stored.rows(), rows, "{form}");
    }
}

/// Stores `eve` (35), has `ann` age to 45, and removes `bob`: behind an index, each kind of damage at once.
fn age_ann_and_lose_bob(w: &WriteTxn) {
    w.store("users/eve", &user(35)).unwrap();
    w.store("users/ann", &user(45)).unwrap();
    assert!(w.rm("users/bob").unwrap());
}

/// A damage: what it is, how a test makes it, then what a check finds.
type Damage = (&'static str, fn(&Stored), Findings);

/// Each damage that leaves an index out of step, whatever its form.
fn damages() -> [Damage; 12] {
    [
        // A write that reached no index.
        (
            "a value stored",
            |stored| stored.behind_the_index(|w| w.store("users/eve", &user(35)).unwrap()),
            Findings::new(&["eve"], &[]),
        ),
        (
            "a directory created",
            |stored| stored.behind_the_index(|w| w.mkdir("users/team").unwrap()),
            Findings::new(&["team"], &[]),
        ),
        (
            "a value moved in",
            |stored| stored.behind_the_index(|w| w.mv("archive/fay", "users/fay").unwrap()),
            Findings::new(&["fay"], &[]),
        ),
        (
            "a value removed",
            |stored| stored.behind_the_index(|w| assert!(w.rm("users/bob").unwrap())),
            Findings::new(&[], &[""]),
        ),
        (
            "a value moved out",
            |stored| stored.behind_the_index(|w| w.mv("users/bob", "archive/bob").unwrap()),
            Findings::new(&[], &[""]),
        ),
        (
            "a value replaced",
            |stored| stored.behind_the_index(|w| w.store("users/ann", &user(45)).unwrap()),
            Findings::new(&["ann"], &["ann"]),
        ),
        // The key of each row is one that the data implies, under a unique index, but for the other entity.
        (
            "two values that exchanged their ages",
            |stored| {
                stored.behind_the_index(|w| {
                    w.store("users/ann", &user(40)).unwrap();
                    w.store("users/bob", &user(30)).unwrap();
                })
            },
            Findings::new(&["ann", "bob"], &["ann", "bob"]),
        ),
        // The rows themselves.
        (
            "a row taken out",
            |stored| {
                stored.take_row("users/bob");
            },
            Findings::new(&["bob"], &[]),
        ),
        (
            "every row taken out",
            |stored| stored.raw(INDEX, |index| index.retain(|_, _| false)).unwrap(),
            Findings::new(&["ann", "bob", "cid"], &[]),
        ),
        (
            "a row that leads to an a-node that never was",
            |stored| {
                let (mut key, mut value) = stored.take_row("users/ann");
                let ghost = AKey::generate().into_bytes();

                // The value of a row is its entity, or nothing where its key ends with it.
                let bytes = if value.is_empty() { &mut key } else { &mut value };
                let at = bytes.len() - ghost.len();
                bytes[at..].copy_from_slice(&ghost);

                stored.put_row(&key, &value);
            },
            Findings::new(&["ann"], &[""]),
        ),
        (
            "a row too short to lead to any",
            |stored| {
                let (mut key, mut value) = stored.take_row("users/ann");
                let bytes = if value.is_empty() { &mut key } else { &mut value };
                bytes.truncate(7);

                stored.put_row(&key, &value);
            },
            Findings::new(&["ann"], &[""]),
        ),
        (
            "all of it at once",
            |stored| {
                stored.take_row("users/cid");
                stored.behind_the_index(age_ann_and_lose_bob);
            },
            Findings::new(&["ann", "cid", "eve"], &["ann", ""]),
        ),
    ]
}

#[test]
fn each_damage_is_found_and_repaired() {
    for (form, def) in forms() {
        for (what, damage, expected) in damages() {
            let what = format!("{form}: {what}");

            let stored = Stored::new(std::slice::from_ref(&def));
            damage(&stored);

            // The check finds the damage, and leaves it.
            let rows = stored.rows();
            let found = stored.table().check_index("by_age").unwrap();
            assert_eq!(Findings::of(&found), expected, "{what}");
            assert!(!found.is_sound(), "{what}");
            assert_eq!(stored.rows(), rows, "{what}");

            // The repair finds the same, and leaves the index as its creation makes it.
            assert_eq!(stored.assert_repaired(&what), found, "{what}");
        }
    }
}

#[test]
fn a_stale_entry_tells_the_entity_that_it_leads_to() {
    for (form, def) in forms() {
        let stored = Stored::new(&[def]);
        let [ann, bob] = ["users/ann", "users/bob"].map(|path| stored.akey(path));

        // `ann` is older, `bob` is gone, and the row of `cid` holds the key of no a-node.
        stored.behind_the_index(|w| {
            w.store("users/ann", &user(45)).unwrap();
            w.rm("users/bob").unwrap();
        });

        let (mut key, mut value) = stored.take_row("users/cid");
        let bytes = if value.is_empty() { &mut key } else { &mut value };
        bytes.truncate(bytes.len() - 1);
        stored.put_row(&key, &value);

        // In the order of the index, by the ages that the entries hold: 30, 40 and 50.
        let report = stored.table().check_index("by_age").unwrap();
        let entities = report.stale().iter().map(StaleEntry::entity).collect::<Vec<_>>();
        if value.is_empty() {
            // The end of such a key still reads as that of an a-node, though of none that there is.
            assert_eq!(entities[..2], [Some(ann), Some(bob)], "{form}");
            assert!(
                entities[2].is_some_and(|entity| ![ann, bob].contains(&entity)),
                "{form}"
            );
        } else {
            assert_eq!(entities, [Some(ann), Some(bob), None], "{form}");
        }

        assert_eq!(
            Findings::of(&report),
            Findings::new(&["ann", "cid"], &["ann", "", ""]),
            "{form}"
        );
    }
}

/// Has five users hold two ages, written where no index sees them: `ann`, `cid` and `eve` are 30, as `ann` was,
/// `bob` and `dan` are 20. The order of the ages is not that of the first users to hold them.
fn share_ages(w: &WriteTxn) {
    for (path, age) in [
        ("users/bob", 20),
        ("users/cid", 30),
        ("users/dan", 20),
        ("users/eve", 30),
    ] {
        w.store(path, &user(age)).unwrap();
    }
}

#[test]
fn a_key_that_several_entities_hold_is_reported_with_all_of_them() {
    for (form, def) in forms() {
        let unique = def.unique();
        let stored = Stored::new(&[def]);
        stored.behind_the_index(share_ages);

        // In the order of the index, 20 comes first. `ann` alone has the entry of its age.
        let unshared = Findings::new(&["bob", "cid", "dan", "eve"], &["bob", "cid"]);
        let shared: &[&[&str]] = &[&["bob", "dan"], &["ann", "cid", "eve"]];
        let expected = unshared.with_shared(if unique { shared } else { &[] });

        let found = stored.table().check_index("by_age").unwrap();
        assert_eq!(Findings::of(&found), expected, "{form}");

        // Only a unique index gives a key to a single entity: any other is repaired.
        if !unique {
            assert_eq!(stored.assert_repaired(form), found, "{form}");
        }
    }
}

#[test]
fn a_repair_that_a_shared_key_refuses_changes_nothing() {
    for (form, def) in forms().into_iter().filter(|(_, def)| def.unique()) {
        let stored = Stored::new(&[def]);
        stored.behind_the_index(share_ages);

        let rows = stored.rows();
        {
            let table = stored.table();
            let found = table.check_index("by_age").unwrap();

            // The error names two of the entities, and its report all of them, with every other finding.
            let refused = table.repair_index("by_age").unwrap_err();
            assert_eq!(
                refused.to_string(),
                "unique index 'by_age' cannot be repaired: 'users/bob' and 'users/dan' hold the same key",
                "{form}"
            );
            assert_matches!(refused, AdbError::SharedKeys { report } if *report == found, "{form}");
        }

        assert_eq!(stored.rows(), rows, "{form}");

        // Once one entity alone holds each key, the index is repaired. `dan` still has no entry,
        // and the first ones of `bob` and of `cid` are still there, though `bob` has another, and `cid` is gone.
        {
            let w = stored.table().write().unwrap();
            w.store("users/bob", &user(41)).unwrap();
            w.store("users/eve", &user(51)).unwrap();
            assert!(w.rm("users/cid").unwrap());
            w.commit().unwrap();
        }

        let repaired = stored.assert_repaired(form);
        assert_eq!(Findings::of(&repaired), Findings::new(&["dan"], &["bob", ""]), "{form}");
    }
}

#[test]
fn nulls_share_a_key_only_where_they_are_not_distinct() {
    for (form, def) in forms() {
        let strict = def.nulls() == Nulls::NotDistinct;
        let stored = Stored::new(&[def]);

        // A user with no age and a directory hold a `Null` alike.
        stored.behind_the_index(|w| {
            w.store("users/dan", &User::new()).unwrap();
            w.store("users/eve", &User::new()).unwrap();
            w.mkdir("users/team").unwrap();
        });

        let unshared = Findings::new(&["dan", "eve", "team"], &[]);
        let shared: &[&[&str]] = &[&["dan", "eve", "team"]];
        let expected = unshared.with_shared(if strict { shared } else { &[] });

        let found = stored.table().check_index("by_age").unwrap();
        assert_eq!(Findings::of(&found), expected, "{form}");

        if strict {
            let refused = stored.table().repair_index("by_age").unwrap_err();
            assert_matches!(refused, AdbError::SharedKeys { report } if *report == found, "{form}");
        } else {
            assert_eq!(stored.assert_repaired(form), found, "{form}");
        }
    }
}

/// The record of a file that requires the one feature `unique-nulls-distinct`: a count, then the length of the name.
fn nulls_distinct_required() -> Vec<u8> {
    let feature = b"unique-nulls-distinct";

    [
        &1_u32.to_be_bytes(),
        &(feature.len() as u32).to_be_bytes(),
        feature.as_slice(),
    ]
    .concat()
}

/// A database with a unique index, which keeps `dan`, a user with no age, distinct from any other.
/// Returns the row of `dan` as well, taken out: it ends its key with that of the entity, which is its value.
fn ageless_dan() -> (Stored, (Vec<u8>, Vec<u8>)) {
    let stored = Stored::new(&[by_age(true)]);
    let w = stored.table().write().unwrap();
    w.store("users/dan", &User::new()).unwrap();
    w.commit().unwrap();

    let row = stored.take_row("users/dan");
    assert!(row.0.ends_with(&row.1));

    (stored, row)
}

#[test]
fn a_null_entry_of_an_earlier_release_is_no_damage() {
    // ArborDb 1.0 ended the key of every unique entry with its columns,
    // and required no feature of the release that opens its file.
    let (stored, (key, dan)) = ageless_dan();
    stored.put_row(&key[..key.len() - dan.len()], &dan);
    stored
        .raw(METADATA, |meta| meta.remove(REQUIREMENTS).map(drop))
        .unwrap();

    let rows = stored.rows();
    assert!(stored.table().check_index("by_age").unwrap().is_sound());
    assert_eq!(stored.rows(), rows);

    // A repair finds nothing either, but writes the entry as this release does, and records what that requires.
    assert!(stored.table().repair_index("by_age").unwrap().is_sound());
    assert_ne!(stored.rows(), rows);
    assert!(stored.rows().contains(&(key, dan)));
    assert_eq!(stored.record(REQUIREMENTS), nulls_distinct_required());

    assert!(stored.assert_repaired("in the form of this release").is_sound());
}

#[test]
fn a_null_entry_of_an_earlier_release_that_serves_no_entity_is_stale() {
    // `dan` has one in the form of this release as well.
    let (stored, (key, dan)) = ageless_dan();
    stored.put_row(&key, &dan);
    stored.put_row(&key[..key.len() - dan.len()], &dan);

    let repaired = stored.assert_repaired("an entry in both forms");
    assert_eq!(Findings::of(&repaired), Findings::new(&[], &["dan"]));

    // It leads to an a-node which is gone, and `dan` has none.
    let (stored, (key, dan)) = ageless_dan();
    stored.put_row(&key[..key.len() - dan.len()], &AKey::generate().into_bytes());

    let repaired = stored.assert_repaired("the entry of another entity");
    assert_eq!(Findings::of(&repaired), Findings::new(&["dan"], &[""]));
}

#[test]
fn a_repair_records_the_feature_that_its_entries_require() {
    // A unique index keeps `eve`, a user with no age, distinct from any other:
    // ArborDb 1.0 cannot maintain such an entry.
    let stored = Stored::new(&[by_age(true)]);
    stored.behind_the_index(|w| w.store("users/eve", &User::new()).unwrap());
    assert!(stored.record(REQUIREMENTS).is_empty());

    // Any later write of such an entry would record it as well.
    assert!(!stored.table().repair_index("by_age").unwrap().is_sound());
    assert_eq!(stored.record(REQUIREMENTS), nulls_distinct_required());
}

/// An index that keys the entities that `pattern` selects by their age.
fn named(name: &str, pattern: &str) -> IndexDef {
    let columns = vec![IndexColumn::asc(VPath::root().child_name("age"))];

    IndexDef::new(String::from(name), String::from(pattern), columns, false)
}

#[test]
fn every_index_of_a_table_is_checked_on_its_own() {
    let stored = Stored::new(&[
        named("users", USERS),
        by_age(true),
        named("archive", "archive/*"),
        named("directories", "*"),
    ]);

    // Another table has an index of the same name, over values of its own.
    {
        let other = ArborDb::open(&stored.path).unwrap().open_table("other").unwrap();
        other.create_index(&by_age(false)).unwrap();

        assert!(other.check_index("by_age").unwrap().is_sound());
        assert_eq!(other.check_indexes().unwrap().len(), 1);
    }

    stored.behind_the_index(|w| w.mv("users/bob", "archive/bob").unwrap());

    let table = stored.table();
    let reports = table.check_indexes().unwrap();
    let found = reports
        .iter()
        .map(|report| (report.index(), Findings::of(report)))
        .collect::<Vec<_>>();

    let archived = Findings {
        missing: vec![String::from("archive/bob")],
        ..Findings::default()
    };

    // In the order of their registration.
    assert_eq!(
        found,
        [
            ("users", Findings::new(&[], &[""])),
            ("by_age", Findings::new(&[], &[""])),
            ("archive", archived),
            ("directories", Findings::default()),
        ]
    );

    for report in &reports {
        assert_eq!(&table.check_index(report.index()).unwrap(), report);
    }

    // A repair of one leaves the others as they are.
    table.repair_index("archive").unwrap();
    let sound = table
        .check_indexes()
        .unwrap()
        .iter()
        .map(IndexReport::is_sound)
        .collect::<Vec<_>>();
    assert_eq!(sound, [false, false, true, true]);
}

#[test]
fn a_table_with_no_index_of_that_name_has_none_to_check_nor_to_repair() {
    let stored = Stored::new(&[by_age(false)]);
    let table = stored.table();

    for (call, answer) in [
        ("check_index", table.check_index("by_name")),
        ("repair_index", table.repair_index("by_name")),
    ] {
        assert_matches!(answer, Err(AdbError::IndexNotFound { index }) if index == "by_name", "{call}");
    }

    // Nor has one that no transaction has written yet.
    let fresh = ArborDb::create_in_memory().unwrap().open_table("t").unwrap();
    assert!(fresh.check_indexes().unwrap().is_empty());
    assert_matches!(fresh.check_index("by_age"), Err(AdbError::IndexNotFound { .. }));
    assert_matches!(fresh.repair_index("by_age"), Err(AdbError::IndexNotFound { .. }));
}

#[test]
fn a_table_that_the_file_lost_reads_as_an_empty_one() {
    for (form, def) in forms() {
        let stored = Stored::new(&[def]);

        // With the entries of every index, which a query finds empty too, then with every value.
        stored.lose(INDEX);

        let found = {
            let table = stored.table();
            let users = table.read().unwrap().find::<User>("by_age", &[]).unwrap();
            assert!(users.is_empty(), "{form}");

            table.check_index("by_age").unwrap()
        };
        assert_eq!(
            Findings::of(&found),
            Findings::new(&["ann", "bob", "cid"], &[]),
            "{form}"
        );
        assert_eq!(stored.assert_repaired(form), found, "{form}");

        stored.lose(DATA);

        let found = stored.table().check_index("by_age").unwrap();
        assert_eq!(Findings::of(&found), Findings::new(&[], &["", "", ""]), "{form}");
        assert_eq!(stored.assert_repaired(form), found, "{form}");
        assert!(stored.rows().is_empty(), "{form}");
    }
}

#[test]
fn a_check_reads_what_is_committed_and_waits_for_no_writer() {
    let stored = Stored::new(&[by_age(true)]);
    let table = stored.table();

    let w = table.write().unwrap();
    w.store("users/eve", &user(35)).unwrap();

    assert!(table.check_index("by_age").unwrap().is_sound());
    assert_eq!(table.check_indexes().unwrap().len(), 1);

    w.commit().unwrap();
    assert!(table.check_index("by_age").unwrap().is_sound());
}

#[test]
fn queries_and_writes_meet_the_damage_that_a_check_reports() {
    let stored = Stored::new(&[by_age(true)]);
    stored.behind_the_index(age_ann_and_lose_bob);

    let table = stored.table();
    let ages = |values: &[Scalar]| {
        let users = table.read().unwrap().find::<User>("by_age", values).unwrap();

        users.iter().map(|user| user["age"]).collect::<Vec<_>>()
    };

    let store = |path: &str, age: i64| {
        let w = table.write().unwrap();
        w.store(path, &user(age))?;

        w.commit()
    };

    // A query misses `eve`, finds `ann` at an age of the past, and skips `bob`, which is gone.
    assert_eq!(ages(&[]), [45, 50]);
    assert_eq!(ages(&[Scalar::I64(30)]), [45]);
    assert!(ages(&[Scalar::I64(40)]).is_empty());

    // The index refuses the key of `bob`, which no user holds,
    // and takes that of `eve` for `gus`: the two then share it.
    assert_matches!(store("users/gus", 40), Err(AdbError::UniqueViolation { index }) if index == "by_age");
    store("users/gus", 35).unwrap();

    let found = table.check_index("by_age").unwrap();
    let expected = Findings::new(&["ann", "eve"], &["ann", ""]).with_shared(&[&["eve", "gus"]]);
    assert_eq!(Findings::of(&found), expected);

    // Once `gus` gives it up, a repair has the index find each user, and refuse the keys that they hold alone.
    store("users/gus", 36).unwrap();
    table.repair_index("by_age").unwrap();

    assert_eq!(ages(&[]), [35, 36, 45, 50]);
    store("users/bob", 40).unwrap();
    assert_matches!(store("users/gus", 45), Err(AdbError::UniqueViolation { index }) if index == "by_age");
}

#[cfg(feature = "entry-timestamps")]
#[test]
fn neither_a_check_nor_a_repair_is_an_access_of_a_value() {
    let stored = Stored::new(&[by_age(true)]);
    stored.take_row("users/bob");

    let db = ArborDb::open(&stored.path).unwrap();
    let table = db.open_table("t").unwrap();
    let times = || {
        let r = table.read().unwrap();

        ["users", "users/ann", "users/bob"].map(|path| r.times(path).unwrap().unwrap())
    };

    let before = times();
    std::thread::sleep(std::time::Duration::from_millis(5));

    table.check_index("by_age").unwrap();
    table.check_indexes().unwrap();
    table.repair_index("by_age").unwrap();
    db.flush_access_times().unwrap();

    assert_eq!(times(), before);
}

#[cfg(feature = "permissions")]
mod rights {
    //! Under `permissions`, only the master user and the members of the master group check and repair an index.

    use super::*;

    use arbordb::{
        acl::{AclClass, Rights},
        AdbResult,
    };

    /// The message that refuses a user that administers nothing.
    const MANAGERS_ONLY: &str = "managing indexes requires the master user or a master-group member";

    /// The message with which [`Table::write`] refuses the guest.
    const READ_ONLY: &str = "the guest user is read-only";

    /// A protected database: `ada` belongs to the master group, `sam` to the super group, and `alice` to none.
    /// Only the master may read `users/bob`, whose entry is out of the index.
    fn protected() -> Stored {
        let stored = Stored::new(&[by_age(true)]);

        {
            let master = ArborDb::open(&stored.path).unwrap().change_password("pw").unwrap();
            for name in ["ada", "sam", "alice"] {
                master.add_user(name, name, false).unwrap();
            }

            master.assign_user_to_group("ada", "master").unwrap();
            master.assign_user_to_group("sam", "super").unwrap();

            let w = master.open_table("t").unwrap().write().unwrap();
            w.set_acl("users/bob", AclClass::Other, Rights::None).unwrap();
            w.commit().unwrap();
        }

        stored.take_row("users/bob");

        stored
    }

    fn open_as(stored: &Stored, name: &str) -> Table {
        let password = if name == "master" { "pw" } else { name };
        let db = ArborDb::open_with_authentication(&stored.path, name, password).unwrap();

        db.open_table("t").unwrap()
    }

    /// Each call that checks or repairs an index, made through `table`, beside its name:
    /// on the index that is there, then on one that is not.
    fn calls(table: &Table) -> Vec<(&'static str, AdbResult<()>)> {
        vec![
            ("check_index", table.check_index("by_age").map(drop)),
            ("check_index (none)", table.check_index("by_name").map(drop)),
            ("check_indexes", table.check_indexes().map(drop)),
            ("repair_index", table.repair_index("by_age").map(drop)),
            ("repair_index (none)", table.repair_index("by_name").map(drop)),
        ]
    }

    #[test]
    fn a_user_that_administers_nothing_neither_checks_nor_repairs_an_index() {
        let stored = protected();
        let rows = stored.rows();

        for name in ["alice", "sam"] {
            for (call, answer) in calls(&open_as(&stored, name)) {
                assert_matches!(
                    answer,
                    Err(AdbError::PermissionDenied(message)) if message == MANAGERS_ONLY,
                    "{name}: {call}"
                );
            }
        }

        // The guest is refused as well, a repair as every write is.
        for (call, answer) in calls(&stored.table()) {
            let refusal = if call.starts_with("repair") {
                READ_ONLY
            } else {
                MANAGERS_ONLY
            };
            assert_matches!(answer, Err(AdbError::PermissionDenied(message)) if message == refusal, "guest: {call}");
        }

        assert_eq!(stored.rows(), rows);
    }

    #[test]
    fn an_administrator_checks_and_repairs_the_entries_of_values_that_it_may_not_read() {
        for name in ["master", "ada"] {
            let stored = protected();
            let table = open_as(&stored, name);

            let read = table.read().unwrap().load::<User>("users/bob");
            if name == "ada" {
                assert_matches!(read, Err(AdbError::PermissionDenied(_)));
            }

            let found = table.check_index("by_age").unwrap();
            assert_eq!(Findings::of(&found), Findings::new(&["bob"], &[]), "{name}");
            assert_eq!(table.check_indexes().unwrap(), std::slice::from_ref(&found), "{name}");

            assert_eq!(table.repair_index("by_age").unwrap(), found, "{name}");
            assert!(table.check_index("by_age").unwrap().is_sound(), "{name}");
        }
    }
}
