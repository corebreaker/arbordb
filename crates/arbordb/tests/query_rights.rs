//! What an index query finds for each user of a protected database (`permissions`):
//! the values that it may `load` at their paths, and no other.
//!
//! An index spans the values of every owner, whoever may read them.
//! So a query skips, whichever way it runs, a value that the ACL of its file closes to the user,
//! and one below a directory that the user may not go down, whatever the ACL of the file:
//! it tells neither the value, nor its key, nor its path, nor that it is there.
//!
//! The rows of an index carry no seal, where each a-node does.
//! A query tells the key or the path of an entity where the path leads to it, by directories whose seal it checks,
//! and the columns that it tells are read from the value, sealed as well:
//! whoever alters a row may hide a value, misplace it among the others,
//! or have a directory pass for one where no value is read, and nothing more.

#![cfg(feature = "permissions")]

mod older_indexes;
mod raw_entries;

use std::{assert_matches, collections::BTreeMap, iter::zip, path::PathBuf};

use redb::{Database, ReadableTable, TableDefinition};
use tempfile::TempDir;

use arbordb::{
    acl::{AclClass, Rights},
    data::Scalar,
    index::{IndexColumn, IndexDef},
    path::{APath, VPath},
    txn::{FoundEntry, IndexQuery},
    AKey,
    AdbError,
    AdbResult,
    ArborDb,
    Table,
};

use raw_entries::is_file;

/// The table `t`: the entry of each a-node, by its key.
const DATA: TableDefinition<u128, &[u8]> = TableDefinition::new("t");

/// The rows of every index.
const INDEX: TableDefinition<&[u8], &[u8]> = TableDefinition::new("$index");

/// The length of the id of an index, which starts the key of each of its rows.
const ID_LEN: usize = 4;

/// The length of the key of an entity, which ends the key of the row of an index that is not unique.
const ENTITY_LEN: usize = 16;

/// A user: an age, by which the index `by_age` orders it.
type User = BTreeMap<String, i64>;

fn user(age: i64) -> User {
    BTreeMap::from([(String::from("age"), age)])
}

/// Each value of the table, with its age, in the order of the index, which selects them all:
///
/// - `open/ann`, which everyone may read;
/// - `open/bob`, closed to all but its owner, the master;
/// - `hr/cid`, open to everyone, in a directory closed to all but its owner, the master;
/// - `own/dan`, which belongs to `alice`, as its directory does, both closed to all but her.
const VALUES: [(&str, i64); 4] = [("open/ann", 10), ("open/bob", 20), ("hr/cid", 30), ("own/dan", 40)];

/// Each user, with the values that it may load. The guest gives no name.
const USERS: [(&str, &[&str]); 4] = [
    ("master", &["open/ann", "open/bob", "hr/cid", "own/dan"]),
    ("alice", &["open/ann", "own/dan"]),
    ("bob", &["open/ann"]),
    ("", &["open/ann"]),
];

/// A protected database in a file of its own, which each user opens in turn.
struct Stored {
    /// The path of the file.
    path: PathBuf,
    /// The key of each of [`VALUES`].
    keys: [AKey; VALUES.len()],
    /// Its folder, removed with it.
    _dir: TempDir,
}

impl Stored {
    /// A database whose table `t` holds [`VALUES`], and the directory `open/team`, which the index selects too.
    /// The rows of the index hold no name where it is `older`, as those of ArborDb 1.0.
    fn new(older: bool) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("db.redb");

        let master = ArborDb::create(&path).unwrap().change_password("master").unwrap();
        for name in ["alice", "bob"] {
            master.add_user(name, name, false).unwrap();
        }

        let table = master.open_table("t").unwrap();
        let age = IndexColumn::asc(VPath::root().child_name("age"));
        let by_age = IndexDef::new(String::from("by_age"), String::from("*/*"), vec![age], false);
        table.create_index(&by_age).unwrap();

        let w = table.write().unwrap();
        for (path, age) in VALUES {
            w.store(path, &user(age)).unwrap();
        }

        w.mkdir("open/team").unwrap();
        for path in ["own", "own/dan"] {
            w.chown(path, "alice").unwrap();
        }

        for path in ["open/bob", "hr", "own", "own/dan"] {
            w.set_acl(path, AclClass::Other, Rights::None).unwrap();
        }

        let keys = VALUES.map(|(path, _)| w.key_of(path).unwrap().unwrap());
        w.commit().unwrap();
        drop(table);
        drop(master);

        if older {
            older_indexes::forget_names(&path, &[false]);
        }

        Self {
            path,
            keys,
            _dir: dir,
        }
    }

    /// The key of the value at `path`.
    fn key_of(&self, path: &str) -> AKey {
        let (_, key) = zip(VALUES, self.keys).find(|((at, _), _)| *at == path).unwrap();

        key
    }

    /// The table `t`, as `user` opens the database.
    fn open_as(&self, user: &str) -> Table {
        let db = if user.is_empty() {
            ArborDb::open(&self.path)
        } else {
            ArborDb::open_with_authentication(&self.path, user, user)
        };

        db.unwrap().open_table("t").unwrap()
    }

    /// Has `edit` alter the raw table `def`, as whoever may write the file can, but has no key to seal it.
    fn alter<K, V>(&self, def: TableDefinition<'_, K, V>, edit: impl FnOnce(&mut redb::Table<'_, K, V>))
    where
        K: redb::Key + 'static,
        V: redb::Value + 'static, {
        let db = Database::open(&self.path).unwrap();
        let txn = db.begin_write().unwrap();
        edit(&mut txn.open_table(def).unwrap());
        txn.commit().unwrap();
    }

    /// Flips a bit of the entry that `holds` tells, one alone.
    fn tamper(&self, holds: impl Fn(&[u8]) -> bool) {
        self.alter(DATA, |data| {
            let entries = data
                .iter()
                .unwrap()
                .map(|entry| {
                    let (akey, entry) = entry.unwrap();

                    (akey.value(), entry.value().to_vec())
                })
                .filter(|(_, entry)| holds(entry))
                .collect::<Vec<_>>();

            let [(akey, entry)] = &entries[..] else {
                panic!("{} entries", entries.len());
            };

            let mut altered = entry.clone();
            *altered.last_mut().unwrap() ^= 1;
            data.insert(*akey, altered.as_slice()).unwrap();
        });
    }

    /// Has `edit` alter the rows of the index, each told by its encoded columns, its entity, then what it holds.
    fn forge(&self, edit: impl FnOnce(&mut Vec<[Vec<u8>; 3]>)) {
        self.alter(INDEX, |index| {
            let mut rows = Vec::new();
            let mut id = Vec::new();

            while let Some((key, value)) = index.pop_first().unwrap() {
                let key = key.value();
                let (columns, entity) = key[ID_LEN..].split_at(key.len() - ID_LEN - ENTITY_LEN);

                id = key[..ID_LEN].to_vec();
                rows.push([columns.to_vec(), entity.to_vec(), value.value().to_vec()]);
            }

            edit(&mut rows);

            for [columns, entity, value] in rows {
                let key = [id.as_slice(), &columns, &entity].concat();
                index.insert(key.as_slice(), value.as_slice()).unwrap();
            }
        });
    }
}

/// The age of the value at `path`.
fn age_of(path: &str) -> i64 {
    let (_, age) = VALUES.iter().find(|(at, _)| *at == path).unwrap();

    *age
}

impl Stored {
    /// Asserts that each way to run `query` finds the values of the table at `paths` below `view`, in this order,
    /// and no other, or the first ones alone, or the last ones, up to a limit:
    /// a value closed to the user does not count.
    #[track_caller]
    fn assert_found<'t>(&self, query: impl Fn() -> IndexQuery<'t>, view: &str, paths: &[&str], what: &str) {
        let mut paths = paths.to_vec();
        paths.retain(|path| path.starts_with(view));
        self.assert_each_way(&query, view, &paths, what);

        for limit in 0..=paths.len() + 1 {
            self.assert_each_way(&|| query().limit(limit), view, &paths[..limit.min(paths.len())], what);
        }

        paths.reverse();
        for limit in 0..=paths.len() + 1 {
            let last = &paths[..limit.min(paths.len())];
            self.assert_each_way(&|| query().reversed().limit(limit), view, last, what);
        }
    }

    /// Asserts that each way to run `query` finds the values of the table at `paths`, in this order, and no other,
    /// tells the key of each, and its path without the first names, as many as those of `view`.
    #[track_caller]
    fn assert_each_way<'t>(&self, query: &impl Fn() -> IndexQuery<'t>, view: &str, paths: &[&str], what: &str) {
        let ages = paths.iter().map(|path| age_of(path)).collect::<Vec<_>>();
        let keys = paths.iter().map(|path| self.key_of(path)).collect::<Vec<_>>();
        let told = paths
            .iter()
            .map(|path| APath::parse(path[view.len()..].trim_start_matches('/')).unwrap())
            .collect::<Vec<_>>();

        let users = query().run::<User>().unwrap();
        assert_eq!(users.iter().map(|user| user["age"]).collect::<Vec<_>>(), ages, "{what}");

        let entries = query().run_entries().unwrap();
        assert!(entries.iter().map(FoundEntry::key).eq(keys.iter().copied()), "{what}");
        assert!(entries.iter().map(FoundEntry::path).eq(&told), "{what}");
        assert!(
            zip(&entries, &ages).all(|(entry, age)| entry.columns() == [Scalar::I64(*age)]),
            "{what}"
        );

        assert_eq!(query().run_keys().unwrap(), keys, "{what}");
        assert_eq!(query().run_paths().unwrap(), told, "{what}");
        assert_eq!(query().count().unwrap(), paths.len(), "{what}");
    }
}

#[test]
fn each_user_finds_the_values_that_it_may_load_alone() {
    for older in [false, true] {
        let stored = Stored::new(older);

        for (name, readable) in USERS {
            let what = format!("'{name}', older: {older}");
            let table = stored.open_as(name);
            let r = table.read().unwrap();

            // The rights to go down to a value, then to read it, are those that a `load` needs.
            for (path, age) in VALUES {
                match r.load::<User>(path) {
                    Ok(loaded) => {
                        assert_eq!(loaded, Some(user(age)));
                        assert!(readable.contains(&path), "{what}: {path}");
                    }
                    Err(error) => {
                        assert_matches!(error, AdbError::PermissionDenied(_));
                        assert!(!readable.contains(&path), "{what}: {path}");
                    }
                }
            }

            stored.assert_found(|| r.query("by_age"), "", readable, &what);
            assert_eq!(r.find::<User>("by_age", &[]).unwrap().len(), readable.len(), "{what}");

            // Neither does a value closed to the user answer a query that asks for its age, or for its directory.
            for (path, age) in VALUES {
                let is_readable = usize::from(readable.contains(&path));
                let of_age = || r.query("by_age").prefixed(&[Scalar::I64(age)]);
                assert_eq!(of_age().run_keys().unwrap().len(), is_readable, "{what}: {path}");
                assert_eq!(of_age().run_paths().unwrap().len(), is_readable, "{what}: {path}");
                assert_eq!(of_age().run_entries().unwrap().len(), is_readable, "{what}: {path}");
                assert_eq!(of_age().count().unwrap(), is_readable, "{what}: {path}");

                let at = || r.query("by_age").under(APath::parse(path).unwrap());
                assert_eq!(at().run::<User>().unwrap().len(), is_readable, "{what}: {path}");
                assert_eq!(at().count().unwrap(), is_readable, "{what}: {path}");

                // Nor one that asks for a range of ages.
                let from = |paths: &[&'static str]| {
                    let mut paths = paths.to_vec();
                    paths.retain(|path| age_of(path) >= age);

                    paths
                };
                let from_age = || r.query("by_age").range(Scalar::I64(age)..);
                stored.assert_found(from_age, "", &from(readable), &format!("{what}, from {age}"));
            }

            for view in ["open", "hr", "own"] {
                let rooted = r.rooted(view).unwrap();
                stored.assert_found(|| rooted.query("by_age"), view, readable, &format!("{what}, in {view}"));
            }

            // The guest begins no write transaction.
            if name.is_empty() {
                assert_matches!(table.write().map(drop), Err(AdbError::PermissionDenied(_)));

                continue;
            }

            let w = table.write().unwrap();
            stored.assert_found(|| w.query("by_age"), "", readable, &what);
            assert_eq!(w.find::<User>("by_age", &[]).unwrap().len(), readable.len(), "{what}");

            let rooted = w.rooted("open").unwrap();
            stored.assert_found(|| rooted.query("by_age"), "open", readable, &what);
        }
    }
}

#[test]
fn a_query_follows_the_rights_and_the_values_that_its_transaction_changes() {
    for older in [false, true] {
        let stored = Stored::new(older);
        let table = stored.open_as("alice");
        let w = table.write().unwrap();
        let texts = || {
            let paths = w.query("by_age").run_paths().unwrap();
            assert_eq!(w.query("by_age").count().unwrap(), paths.len());
            assert_eq!(w.query("by_age").run::<User>().unwrap().len(), paths.len());
            assert_eq!(w.query("by_age").run_keys().unwrap().len(), paths.len());
            assert_eq!(w.query("by_age").run_entries().unwrap().len(), paths.len());

            paths.iter().map(APath::to_string).collect::<Vec<_>>()
        };
        assert_eq!(texts(), ["open/ann", "own/dan"]);

        w.store("own/eve", &user(5)).unwrap();
        assert_eq!(texts(), ["own/eve", "open/ann", "own/dan"]);

        w.mv("own/dan", "own/zoe").unwrap();
        assert_eq!(texts(), ["own/eve", "open/ann", "own/zoe"]);

        // `alice` closes a value to herself, then the directory that holds them, which she still owns.
        w.set_acl("own/eve", AclClass::User, Rights::None).unwrap();
        assert_eq!(texts(), ["open/ann", "own/zoe"]);

        w.set_acl("own", AclClass::User, Rights::None).unwrap();
        assert_eq!(texts(), ["open/ann"]);

        w.commit().unwrap();

        let r = table.read().unwrap();
        assert_eq!(r.query("by_age").count().unwrap(), 1);
        drop(r);
        drop(table);

        // The master finds them all.
        let table = stored.open_as("master");
        assert_eq!(table.read().unwrap().query("by_age").count().unwrap(), 5);
    }
}

/// A way to run a query, whatever it finds.
type Way = fn(IndexQuery<'_>) -> AdbResult<()>;

/// Each of them, beside its name.
const WAYS: [(&str, Way); 5] = [
    ("run", |query| query.run::<User>().map(drop)),
    ("run_entries", |query| query.run_entries().map(drop)),
    ("run_keys", |query| query.run_keys().map(drop)),
    ("run_paths", |query| query.run_paths().map(drop)),
    ("count", |query| query.count().map(|_| ())),
];

/// Asserts that, for each user, the ways to run a query named in `refused` find an a-node that was tampered with,
/// and that the others find what they would find without it: those of the master, then those of any other user.
///
/// Each runs twice in one transaction, which remembers the checks that passed, and those alone.
#[track_caller]
fn assert_tampered(stored: &Stored, refused: [&[&str]; 2]) {
    for (name, _) in USERS {
        let refused = refused[usize::from(name != "master")];
        let table = stored.open_as(name);

        for (way, run) in WAYS {
            let r = table.read().unwrap();
            let mut answers = Vec::from([(); 2].map(|()| run(r.query("by_age"))));
            if !name.is_empty() {
                let w = table.write().unwrap();
                answers.extend([(); 2].map(|()| run(w.query("by_age"))));
            }

            for answer in answers {
                if refused.contains(&way) {
                    assert_matches!(answer, Err(AdbError::Tampered(_)), "'{name}': {way}");
                } else {
                    assert_matches!(answer, Ok(()), "'{name}': {way}");
                }
            }
        }
    }
}

#[test]
fn a_query_checks_the_seal_of_each_a_node_that_it_reads() {
    for older in [false, true] {
        // The value of `ann`, by its age: no user needs it to find where it is.
        let stored = Stored::new(older);
        let age = age_of("open/ann").to_be_bytes();
        stored.tamper(|entry| is_file(entry) && entry.windows(age.len()).any(|bytes| bytes == age));
        assert_tampered(&stored, [&["run", "run_entries"]; 2]);

        // Its directory: the master, whom no right binds, goes down none to load a value, nor to count one.
        let stored = Stored::new(older);
        stored.tamper(|entry| !is_file(entry) && entry.windows(3).any(|bytes| bytes == b"ann"));
        assert_tampered(
            &stored,
            [
                &["run_entries", "run_keys", "run_paths"],
                &["run", "run_entries", "run_keys", "run_paths", "count"],
            ],
        );

        // A user that may read the directory, and finds it altered, goes down it no more than before.
        let r = stored.open_as("alice").read().unwrap();
        assert_matches!(r.ls("open"), Err(AdbError::Tampered(_)));
        assert_matches!(r.query("by_age").run_keys(), Err(AdbError::Tampered(_)));
        assert_matches!(r.query("by_age").run_paths(), Err(AdbError::Tampered(_)));
    }
}

#[test]
fn a_forged_row_tells_neither_the_key_nor_the_path_nor_the_columns_of_another_value() {
    // The rows of `ann`, `bob`, `cid` and `dan`, once that of the directory, whose age is `Null`, is left out.
    let forge = |stored: &Stored, edit: fn(&mut [[Vec<u8>; 3]])| {
        stored.forge(|rows| {
            assert_eq!(rows.len(), VALUES.len() + 1);
            edit(&mut rows[1..]);
        });
    };

    let entries = |stored: &Stored, name: &str| {
        let table = stored.open_as(name);
        let r = table.read().unwrap();
        let entries = r.query("by_age").run_entries().unwrap();
        let keys = r.query("by_age").run_keys().unwrap();
        let paths = r.query("by_age").run_paths().unwrap();
        assert!(entries.iter().map(FoundEntry::key).eq(keys));
        assert!(entries.iter().map(FoundEntry::path).eq(&paths));

        entries
            .into_iter()
            .map(|entry| {
                let path = entry.path().to_string();
                assert_eq!(entry.key(), stored.key_of(&path));

                match entry.columns() {
                    [Scalar::I64(age)] => (path, *age),
                    columns => panic!("{columns:?}"),
                }
            })
            .collect::<Vec<_>>()
    };

    let at = |path: &str| (String::from(path), age_of(path));

    // `ann` and `bob` exchange their columns: each keeps its own age, at the place of the other.
    let stored = Stored::new(false);
    forge(&stored, |rows| {
        let ann = rows[0][0].clone();
        rows[0][0] = std::mem::replace(&mut rows[1][0], ann);
    });
    assert_eq!(
        entries(&stored, "master"),
        ["open/bob", "open/ann", "hr/cid", "own/dan"].map(at)
    );
    assert_eq!(entries(&stored, "bob"), ["open/ann"].map(at));

    // `ann` and `cid` exchange their names: neither path leads to its entity, whose key is not told, whoever asks.
    let stored = Stored::new(false);
    forge(&stored, |rows| {
        let ann = rows[0][2].clone();
        rows[0][2] = std::mem::replace(&mut rows[2][2], ann);
    });
    assert_eq!(entries(&stored, "master"), ["open/bob", "own/dan"].map(at));
    assert_eq!(entries(&stored, "alice"), ["own/dan"].map(at));
    assert!(entries(&stored, "bob").is_empty());

    // A user that may not go down to a value by its path does not find it by one that a row makes up for it.
    let table = stored.open_as("bob");
    let r = table.read().unwrap();
    assert!(r.query("by_age").run::<User>().unwrap().is_empty());
    assert_eq!(r.query("by_age").count().unwrap(), 0);

    // The row of the directory tells that it holds a value: neither a value nor a column comes of it,
    // though the ways to run a query that read none take its word.
    let stored = Stored::new(false);
    stored.forge(|rows| assert_eq!(rows[0][2].pop(), Some(0xFE)));
    let r = stored.open_as("master").read().unwrap();
    assert_eq!(r.query("by_age").run::<User>().unwrap().len(), VALUES.len());
    assert_eq!(r.query("by_age").run_entries().unwrap().len(), VALUES.len());
    assert_eq!(r.query("by_age").run_keys().unwrap().len(), VALUES.len() + 1);
    assert_eq!(r.query("by_age").run_paths().unwrap().len(), VALUES.len() + 1);
    assert_eq!(r.query("by_age").count().unwrap(), VALUES.len() + 1);
}
