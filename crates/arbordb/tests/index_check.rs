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
//!
//! The rows of an index hold the names that lead to its entities, but for those of an index that ArborDb 1.0 created,
//! which a repair has hold them: each damage is made in both forms.

mod older_indexes;
mod raw_entries;

use arbordb::{
    data::{MapMut, Scalar},
    index::{IndexColumn, IndexDef, IndexReport, Nulls, StaleEntry},
    path::{APath, VPath},
    txn::{IndexQuery, WriteTxn},
    AKey,
    AdbError,
    ArborDb,
    Table,
};

use redb::{Database, Key, ReadableDatabase, ReadableTable, TableDefinition, TableHandle, Value};
use tempfile::TempDir;

use std::{
    assert_matches,
    collections::BTreeMap,
    fmt::{Display, Formatter, Result as FmtResult},
    path::PathBuf,
};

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

/// A form that the entries of an index take.
struct Form {
    /// How the index keys its entries.
    keyed: &'static str,
    /// The definition of the index.
    def:   IndexDef,
    /// Whether no row of the index holds a name, as ArborDb 1.0 left them.
    older: bool,
}

impl Display for Form {
    fn fmt(&self, f: &mut Formatter<'_>) -> FmtResult {
        let names = if self.older { "without names" } else { "with names" };

        write!(f, "{}, {names}", self.keyed)
    }
}

impl Form {
    /// A database whose table `t` has the index in this form, over the users of [`Stored::new`].
    fn stored(&self) -> Stored {
        let stored = Stored::new(std::slice::from_ref(&self.def));
        if self.older {
            older_indexes::forget_names(&stored.path, &[self.def.unique()]);
        }

        stored
    }
}

/// Each form of index that writes its entries in a way of its own:
/// how it keys them, and whether its rows hold the names that lead to their entities.
fn forms() -> Vec<Form> {
    let keyed = [
        ("not unique", by_age(false)),
        ("unique", by_age(true)),
        (
            "unique, `Null`s not distinct",
            by_age(true).with_nulls(Nulls::NotDistinct),
        ),
    ];

    keyed
        .into_iter()
        .flat_map(|(keyed, def)| {
            [false, true].map(|older| Form {
                keyed,
                def: def.clone(),
                older,
            })
        })
        .collect()
}

/// The key of the child `name` of a directory, from its entry.
fn child(entry: &[u8], name: &str) -> u128 {
    let children = raw_entries::children(entry);

    children
        .into_iter()
        .find(|(child, _)| child == name)
        .map(|(_, akey)| akey)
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

    /// Runs `edit` in a transaction of the table `t`, and commits it.
    fn edited(&self, edit: impl FnOnce(&WriteTxn)) {
        let w = self.table().write().unwrap();
        edit(&w);
        w.commit().unwrap();
    }

    /// Runs `edit` in a transaction of the table `t`, and commits it,
    /// with the registry of the indexes put aside meanwhile, so that it reaches none of them.
    fn behind_the_index(&self, edit: impl FnOnce(&WriteTxn)) {
        let registry = self.record(REGISTRY);
        self.raw(METADATA, |meta| meta.remove(REGISTRY).map(drop)).unwrap();
        self.edited(edit);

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
            .find(|(key, value)| key.ends_with(&akey) || value.starts_with(&akey))
            .expect("a row leads to the entity");

        self.raw(INDEX, |index| index.remove(key.as_slice()).map(drop)).unwrap();

        (key, value)
    }

    /// Puts a row in the index table.
    fn put_row(&self, key: &[u8], value: &[u8]) {
        self.raw(INDEX, |index| index.insert(key, value).map(drop)).unwrap();
    }

    /// Repairs `by_age`, whose rows hold no name where it is `older`, and returns the report of the repair.
    /// The index keeps its id and its definition, is then sound,
    /// and holds the entries that its creation over the same data gives it, once it is created anew.
    #[track_caller]
    fn assert_repaired(&self, older: bool, what: &str) -> IndexReport {
        let before = self.record(REGISTRY);

        let (repaired, def) = {
            let table = self.table();
            let repaired = table.repair_index("by_age").unwrap();
            assert!(table.check_index("by_age").unwrap().is_sound(), "{what}");

            (repaired, table.index_def("by_age").unwrap().unwrap())
        };

        // The one thing that a repair may change there is whether the rows hold names: a bit of the id of the index.
        let after = self.record(REGISTRY);
        assert_eq!(after.len(), before.len(), "{what}");

        let changed = std::iter::zip(before, after)
            .filter(|(before, after)| before != after)
            .collect::<Vec<_>>();
        assert_eq!(changed, if older { vec![(0, 0x80)] } else { Vec::new() }, "{what}");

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
    for form in forms() {
        let stored = form.stored();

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

        // A repair finds nothing either, and leaves every row as it was, but those that hold no name.
        let rows = stored.rows();
        assert_eq!(rows.len(), 3, "{form}: fay, team and zoe");

        assert!(stored.table().repair_index("by_age").unwrap().is_sound(), "{form}");
        assert_eq!(stored.rows() == rows, !form.older, "{form}");
    }
}

/// Stores `eve` (35), has `ann` age to 45, and removes `bob`: behind an index, each kind of damage at once.
fn age_ann_and_lose_bob(w: &WriteTxn) {
    w.store("users/eve", &user(35)).unwrap();
    w.store("users/ann", &user(45)).unwrap();
    assert!(w.rm("users/bob").unwrap());
}

/// The length of the key of an entity.
const ENTITY_LEN: usize = 16;

/// Whether `key`, that of a row of `by_age` with an age, ends with the entity of the row.
/// It holds the id of the index and the age first: under a unique index, it holds nothing else,
/// and the value of the row begins with the entity.
fn ends_with_entity(key: &[u8]) -> bool {
    key.len() > 4 + ENTITY_LEN
}

/// The entity of the row of `by_age` at `key`, which holds `value` and an age, where the row holds it.
fn entity_in<'r>(key: &'r mut [u8], value: &'r mut [u8]) -> &'r mut [u8] {
    if ends_with_entity(key) {
        let at = key.len() - ENTITY_LEN;

        &mut key[at..]
    } else {
        &mut value[..ENTITY_LEN]
    }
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
                entity_in(&mut key, &mut value).copy_from_slice(&AKey::generate().into_bytes());

                stored.put_row(&key, &value);
            },
            Findings::new(&["ann"], &[""]),
        ),
        (
            "a row too short to lead to any",
            |stored| {
                let (mut key, mut value) = stored.take_row("users/ann");
                let bytes = if ends_with_entity(&key) { &mut key } else { &mut value };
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

/// The names in the row of `by_age` at `key`, which holds `value` and an age: what the value holds past the entity,
/// with the byte that tells an entity with no value after them.
fn names_in(key: &[u8], mut value: Vec<u8>) -> Vec<u8> {
    value.split_off(if ends_with_entity(key) { 0 } else { ENTITY_LEN })
}

/// Has the row of the entity at `path` hold what `edit` makes of its names (see [`names_in`]).
fn edit_names(stored: &Stored, path: &str, edit: impl FnOnce(&mut Vec<u8>)) {
    let (key, value) = stored.take_row(path);
    let mut names = names_in(&key, value.clone());
    let entity = &value[..value.len() - names.len()];
    edit(&mut names);

    stored.put_row(&key, &[entity, &names].concat());
}

/// Each damage that leaves the names of an index out of step, where its rows hold them:
/// the row still leads to its entity, under the right key, but tells another path, or none.
fn damaged_names() -> [Damage; 7] {
    let of_ann = || Findings::new(&["ann"], &["ann"]);

    [
        (
            "a row that tells another name",
            |stored| edit_names(stored, "users/ann", |names| *names = b"eve\xFF".to_vec()),
            of_ann(),
        ),
        (
            "a row that tells no name",
            |stored| edit_names(stored, "users/ann", Vec::clear),
            of_ann(),
        ),
        (
            "a row whose name is cut",
            |stored| edit_names(stored, "users/ann", |names| assert_eq!(names.pop(), Some(0xFF))),
            of_ann(),
        ),
        (
            "a row that tells one name more",
            |stored| edit_names(stored, "users/ann", |names| names.extend_from_slice(b"cat\xFF")),
            of_ann(),
        ),
        (
            "a row that tells a value for none",
            |stored| edit_names(stored, "users/ann", |names| names.push(0xFE)),
            of_ann(),
        ),
        (
            "a row that tells a directory for a value",
            |stored| {
                stored.edited(|w| w.mkdir("users/team").unwrap());
                edit_names(stored, "users/team", |names| assert_eq!(names.pop(), Some(0xFE)));
            },
            Findings::new(&["team"], &["team"]),
        ),
        (
            "a value renamed",
            |stored| stored.behind_the_index(|w| w.mv("users/ann", "users/eve").unwrap()),
            Findings::new(&["eve"], &["eve"]),
        ),
    ]
}

#[test]
fn each_damage_is_found_and_repaired() {
    for form in forms() {
        let names = if form.older { Vec::new() } else { damaged_names().into() };

        for (what, damage, expected) in damages().into_iter().chain(names) {
            let what = format!("{form}: {what}");

            let stored = form.stored();
            damage(&stored);

            // The check finds the damage, and leaves it.
            let rows = stored.rows();
            let found = stored.table().check_index("by_age").unwrap();
            assert_eq!(Findings::of(&found), expected, "{what}");
            assert!(!found.is_sound(), "{what}");
            assert_eq!(stored.rows(), rows, "{what}");

            // The repair finds the same, and leaves the index as its creation makes it.
            assert_eq!(stored.assert_repaired(form.older, &what), found, "{what}");
        }
    }
}

#[test]
fn a_renamed_value_leaves_an_index_whose_rows_hold_no_name_in_step() {
    for form in forms().into_iter().filter(|form| form.older) {
        let stored = form.stored();
        stored.behind_the_index(|w| w.mv("users/ann", "users/eve").unwrap());

        assert!(stored.table().check_index("by_age").unwrap().is_sound(), "{form}");
    }
}

#[test]
fn a_stale_entry_tells_the_entity_that_it_leads_to() {
    for form in forms() {
        let stored = form.stored();
        let [ann, bob] = ["users/ann", "users/bob"].map(|path| stored.akey(path));

        // `ann` is older, `bob` is gone, and the row of `cid` holds the key of no a-node.
        stored.behind_the_index(|w| {
            w.store("users/ann", &user(45)).unwrap();
            w.rm("users/bob").unwrap();
        });

        let (mut key, mut value) = stored.take_row("users/cid");
        let ends_with_entity = ends_with_entity(&key);
        if ends_with_entity {
            key.pop();
        } else {
            value.truncate(ENTITY_LEN - 1);
        }
        stored.put_row(&key, &value);

        // In the order of the index, by the ages that the entries hold: 30, 40 and 50.
        let report = stored.table().check_index("by_age").unwrap();
        let entities = report.stale().iter().map(StaleEntry::entity).collect::<Vec<_>>();
        if ends_with_entity {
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
    for form in forms() {
        let unique = form.def.unique();
        let stored = form.stored();
        stored.behind_the_index(share_ages);

        // In the order of the index, 20 comes first. `ann` alone has the entry of its age.
        let unshared = Findings::new(&["bob", "cid", "dan", "eve"], &["bob", "cid"]);
        let shared: &[&[&str]] = &[&["bob", "dan"], &["ann", "cid", "eve"]];
        let expected = unshared.with_shared(if unique { shared } else { &[] });

        let found = stored.table().check_index("by_age").unwrap();
        assert_eq!(Findings::of(&found), expected, "{form}");

        // Only a unique index gives a key to a single entity: any other is repaired.
        if !unique {
            assert_eq!(stored.assert_repaired(form.older, &form.to_string()), found, "{form}");
        }
    }
}

#[test]
fn a_repair_that_a_shared_key_refuses_changes_nothing() {
    for form in forms().into_iter().filter(|form| form.def.unique()) {
        let stored = form.stored();
        stored.behind_the_index(share_ages);

        let rows = stored.rows();
        let records = [REGISTRY, REQUIREMENTS].map(|name| stored.record(name));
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

        // Nor do the rows that hold no name take any, nor does the registry tell that they do.
        assert_eq!(stored.rows(), rows, "{form}");
        assert_eq!(
            [REGISTRY, REQUIREMENTS].map(|name| stored.record(name)),
            records,
            "{form}"
        );

        // Once one entity alone holds each key, the index is repaired. `dan` still has no entry,
        // and the first ones of `bob` and of `cid` are still there, though `bob` has another, and `cid` is gone.
        {
            let w = stored.table().write().unwrap();
            w.store("users/bob", &user(41)).unwrap();
            w.store("users/eve", &user(51)).unwrap();
            assert!(w.rm("users/cid").unwrap());
            w.commit().unwrap();
        }

        let repaired = stored.assert_repaired(form.older, &form.to_string());
        assert_eq!(Findings::of(&repaired), Findings::new(&["dan"], &["bob", ""]), "{form}");
    }
}

#[test]
fn nulls_share_a_key_only_where_they_are_not_distinct() {
    for form in forms() {
        let strict = form.def.nulls() == Nulls::NotDistinct;
        let stored = form.stored();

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
            assert_eq!(stored.assert_repaired(form.older, &form.to_string()), found, "{form}");
        }
    }
}

/// The feature that an index whose rows hold names has its database require.
const ENTRY_NAMES: &str = "index-entry-names";

/// The feature that a unique index has its database require, once it keeps a `Null` distinct.
const NULLS_DISTINCT: &str = "unique-nulls-distinct";

/// The feature that a unique index whose `Null`s are not distinct has its database require.
const NULLS_NOT_DISTINCT: &str = "unique-nulls-not-distinct";

/// The record of a file that requires `features`: a count, then each of them after its length.
/// A file that requires none holds no such record.
fn requirements(features: &[&str]) -> Vec<u8> {
    if features.is_empty() {
        return Vec::new();
    }

    let mut record = (features.len() as u32).to_be_bytes().to_vec();
    for feature in features {
        record.extend_from_slice(&(feature.len() as u32).to_be_bytes());
        record.extend_from_slice(feature.as_bytes());
    }

    record
}

/// A database with a unique index in the form of ArborDb 1.0, whose rows hold no name,
/// where this release keeps `dan`, a user with no age, distinct from any other.
/// Returns the row of `dan` as well, taken out: it ends its key with that of the entity, which is its value.
fn ageless_dan() -> (Stored, (Vec<u8>, Vec<u8>)) {
    let stored = Stored::new(&[by_age(true)]);
    older_indexes::forget_names(&stored.path, &[true]);
    stored.edited(|w| w.store("users/dan", &User::new()).unwrap());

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
    assert!(stored.rows().contains(&(key, [dan.as_slice(), b"dan\xFF"].concat())));
    assert_eq!(
        stored.record(REQUIREMENTS),
        requirements(&[ENTRY_NAMES, NULLS_DISTINCT])
    );

    assert!(stored.assert_repaired(false, "in the form of this release").is_sound());
}

#[test]
fn a_row_with_no_entity_in_its_key_serves_no_null_where_the_rows_hold_names() {
    // ArborDb 1.0 never wrote an entry that holds a name: one that is keyed as it keyed them is no older form.
    let stored = Stored::new(&[by_age(true)]);
    stored.edited(|w| w.store("users/dan", &User::new()).unwrap());

    let (key, value) = stored.take_row("users/dan");
    stored.put_row(&key[..key.len() - ENTITY_LEN], &value);

    let repaired = stored.assert_repaired(false, "an entry keyed by its columns alone");
    assert_eq!(Findings::of(&repaired), Findings::new(&["dan"], &["dan"]));
}

#[test]
fn a_null_entry_of_an_earlier_release_that_serves_no_entity_is_stale() {
    // `dan` has one in the form of this release as well.
    let (stored, (key, dan)) = ageless_dan();
    stored.put_row(&key, &dan);
    stored.put_row(&key[..key.len() - dan.len()], &dan);

    let repaired = stored.assert_repaired(true, "an entry in both forms");
    assert_eq!(Findings::of(&repaired), Findings::new(&[], &["dan"]));

    // It leads to an a-node which is gone, and `dan` has none.
    let (stored, (key, dan)) = ageless_dan();
    stored.put_row(&key[..key.len() - dan.len()], &AKey::generate().into_bytes());

    let repaired = stored.assert_repaired(true, "the entry of another entity");
    assert_eq!(Findings::of(&repaired), Findings::new(&["dan"], &[""]));
}

#[test]
fn a_repair_records_the_feature_that_its_entries_require() {
    // A unique index keeps `eve`, a user with no age, distinct from any other:
    // ArborDb 1.0 cannot maintain such an entry.
    let stored = Stored::new(&[by_age(true)]);
    stored.behind_the_index(|w| w.store("users/eve", &User::new()).unwrap());
    assert_eq!(stored.record(REQUIREMENTS), requirements(&[ENTRY_NAMES]));

    // Any later write of such an entry would record it as well.
    assert!(!stored.table().repair_index("by_age").unwrap().is_sound());
    assert_eq!(
        stored.record(REQUIREMENTS),
        requirements(&[ENTRY_NAMES, NULLS_DISTINCT])
    );
}

#[test]
fn a_repair_has_the_rows_of_an_index_hold_names_and_records_what_that_requires() {
    for form in forms().into_iter().filter(|form| form.older) {
        let stored = form.stored();
        let rows = stored.rows();
        let required: &[&str] = if form.def.nulls() == Nulls::NotDistinct {
            &[NULLS_NOT_DISTINCT]
        } else {
            &[]
        };

        // No other call gives them any: neither a check, nor a write, nor the creation of the index that is there.
        {
            let table = stored.table();
            assert!(table.check_index("by_age").unwrap().is_sound(), "{form}");
            table.create_index(&form.def).unwrap();
            table.ensure_index(&form.def).unwrap();
        }
        stored.edited(|w| w.store("users/ann", &user(30)).unwrap());

        assert_eq!(stored.rows(), rows, "{form}");
        assert_eq!(stored.record(REQUIREMENTS), requirements(required), "{form}");

        // The repair finds the index in step, but writes each of its rows anew, with the names that lead there.
        assert!(stored.table().repair_index("by_age").unwrap().is_sound(), "{form}");

        let names = stored.rows().into_iter().map(|(key, value)| names_in(&key, value));
        assert_eq!(
            names.collect::<Vec<_>>(),
            [b"ann\xFF", b"bob\xFF", b"cid\xFF"],
            "{form}"
        );

        let required = [required, &[ENTRY_NAMES]].concat();
        assert_eq!(stored.record(REQUIREMENTS), requirements(&required), "{form}");
        assert!(stored.assert_repaired(false, &form.to_string()).is_sound(), "{form}");
    }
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
    for form in forms() {
        let stored = form.stored();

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
        assert_eq!(stored.assert_repaired(form.older, &form.to_string()), found, "{form}");

        stored.lose(DATA);

        // The index was created anew since.
        let found = stored.table().check_index("by_age").unwrap();
        assert_eq!(Findings::of(&found), Findings::new(&[], &["", "", ""]), "{form}");
        assert_eq!(stored.assert_repaired(false, &form.to_string()), found, "{form}");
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

#[test]
fn a_query_that_loads_no_value_answers_from_the_entries_whatever_the_damage() {
    for form in forms() {
        let stored = form.stored();
        stored.behind_the_index(|w| {
            age_ann_and_lose_bob(w);
            w.mv("users/cid", "archive/cid").unwrap();
        });

        let table = stored.table();
        let r = table.read().unwrap();
        let query = || r.query("by_age");
        let entries = |query: IndexQuery<'_>| {
            query
                .run_entries()
                .unwrap()
                .iter()
                .map(|entry| (entry.path().to_string(), entry.columns().to_vec()))
                .collect::<Vec<_>>()
        };
        let entry = |path: &str, age: i64| (String::from(path), vec![Scalar::I64(age)]);

        // The age of `ann` is of the past, `bob` is gone, and `cid` stands elsewhere.
        // An index whose rows hold no name has them looked for, down the directories: `ann` alone is where it was.
        let found = if form.older {
            vec![entry("users/ann", 30)]
        } else {
            vec![entry("users/ann", 30), entry("users/bob", 40), entry("users/cid", 50)]
        };
        assert_eq!(entries(query()), found, "{form}");
        assert_eq!(query().run_paths().unwrap().len(), found.len(), "{form}");

        // The query that loads the values leaves out the one that is gone, wherever the others stand.
        assert_eq!(query().run::<User>().unwrap(), [user(45), user(50)], "{form}");
        assert_eq!(query().count().unwrap(), 3, "{form}");

        // Each entry tells a key, whatever its form, and needs no path for it: that of `bob` leads to nothing.
        let keys = query().run_keys().unwrap().into_iter();
        assert_eq!(
            keys.map(|key| r.load::<User>(key).unwrap()).collect::<Vec<_>>(),
            [Some(user(45)), None, Some(user(50))],
            "{form}"
        );

        // Once the index is in step, each way finds the values that stand there: `eve` and `ann`.
        drop(r);
        table.repair_index("by_age").unwrap();

        let r = table.read().unwrap();
        let query = || r.query("by_age");
        assert_eq!(
            entries(query()),
            [entry("users/eve", 35), entry("users/ann", 45)],
            "{form}"
        );
        assert_eq!(query().run_keys().unwrap().len(), 2, "{form}");
        assert_eq!(query().run_paths().unwrap().len(), 2, "{form}");
        assert_eq!(query().run::<User>().unwrap(), [user(35), user(45)], "{form}");
        assert_eq!(query().count().unwrap(), 2, "{form}");
    }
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
