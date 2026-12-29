//! The key of an a-node ([`AKey`]): each read takes it in place of a path, and finds what has it wherever it stands.
//!
//! A read by a key answers as the read by the path does, through a snapshot, a writer, or a view of either,
//! and asks for the same rights. A key that nothing has, or that of what stands out of a view,
//! is as a path where nothing stands: the read answers `None`, or fails with [`KeyNotFound`](AdbError::KeyNotFound).
//!
//! `recorded_parents.rs` compares the path that each key tells with the one where its a-node stands,
//! whatever change put it there, and `older_databases.rs` does so in a database that ArborDb 1.0 created.

use std::{assert_matches, collections::BTreeMap, fmt::Debug};

use arbordb::{
    data::{Map, MapMut},
    entry::EntryKind,
    export::{JsonExporter, YamlExporter},
    path::{APath, IntoLocation, Location},
    txn::{ReadTxn, RootedRead, RootedWrite, WriteTxn},
    AKey,
    AdbError,
    AdbResult,
    ArborDb,
    Table,
};

#[cfg(feature = "permissions")]
use arbordb::acl::{AclClass, Rights};

#[cfg(feature = "permissions")]
mod raw_entries;

/// A value of named integers.
type Fields = BTreeMap<String, i64>;

/// A value of one integer, `n`.
fn n(n: i64) -> Fields {
    BTreeMap::from([(String::from("n"), n)])
}

/// Stores the tree that the tests read: three files, one of which stands two directories down, and an empty directory.
fn fill(table: &Table) {
    let w = table.write().unwrap();
    for (path, value) in [("users/ann", 1), ("users/team/bob", 2), ("top", 3)] {
        w.store(path, &n(value)).unwrap();
    }
    w.mkdir("empty").unwrap();
    w.commit().unwrap();
}

/// The path and the key of each a-node that `r` finds, the root first.
fn a_nodes(r: &ReadTxn) -> Vec<(String, AKey)> {
    let mut found = vec![(String::new(), AKey::ROOT)];

    let mut at = 0;
    while let Some((dir, _)) = found.get(at).cloned() {
        if r.kind(&dir).unwrap() == Some(EntryKind::Dir) {
            for entry in r.ls(&dir).unwrap() {
                let path = format!("{dir}/{}", entry.name());

                found.push((String::from(path.trim_start_matches('/')), entry.key()));
            }
        }

        at += 1;
    }

    found
}

/// What `read` answers, as text, or why it fails, but for the place that its error tells.
fn answer<T: Debug>(read: AdbResult<T>) -> Result<String, &'static str> {
    match read {
        Ok(answer) => Ok(format!("{answer:?}")),
        Err(AdbError::ValueNotFound(_) | AdbError::KeyNotFound(_)) => Err("nothing is there"),
        Err(AdbError::CannotAccess(_)) => Err("an a-node of the other kind is there"),
        Err(AdbError::PermissionDenied(_)) => Err("the user may not read there"),
        Err(error) => panic!("{error}"),
    }
}

/// What each read of `$txn`, a transaction or a view, answers at `$at`, a path or a key, beside the name of the read.
macro_rules! answers {
    ($txn:expr, $at:expr) => {{
        let (txn, at) = (&$txn, &$at.into_location().unwrap());
        let fetched: AdbResult<Option<Map<'static, i64>>> = txn.fetch(at);

        [
            ("load", answer(txn.load::<Fields>(at))),
            ("load_value", answer(txn.load_value(at))),
            #[cfg(feature = "serde")]
            ("load_serde_value", answer(txn.load_serde_value::<Fields>(at))),
            (
                "fetch",
                answer(fetched.and_then(|map| map.map(|map| map.keys()).transpose())),
            ),
            ("get", answer(txn.get(at, "n"))),
            ("get_as", answer(txn.get_as::<i64>(at, "n"))),
            ("kind", answer(txn.kind(at))),
            ("exists", answer(txn.exists(at))),
            ("ls", answer(txn.ls(at))),
            ("export_to_json", answer(txn.export_to_json(at, None))),
            ("export_to_yaml", answer(txn.export_to_yaml(at))),
            #[cfg(feature = "entry-timestamps")]
            ("times", answer(txn.times(at))),
            #[cfg(feature = "permissions")]
            ("get_acl", answer(txn.get_acl(at, AclClass::Other))),
            #[cfg(feature = "permissions")]
            ("owner", answer(txn.owner(at))),
            #[cfg(feature = "permissions")]
            ("groups", answer(txn.groups(at))),
        ]
    }};
}

/// `path` as a view of root `view` tells it, or `None` where it is out of the view.
fn below<'p>(path: &'p str, view: &str) -> Option<&'p str> {
    match path.strip_prefix(view)? {
        below if view.is_empty() || below.is_empty() => Some(below),
        below => below.strip_prefix('/'),
    }
}

/// Asserts that `$txn`, a transaction or a view, answers by `$key` as it does by `$path`: each of its reads,
/// then `key_of` and `path_of`, each of which tells the one from the other.
macro_rules! assert_alike {
    ($txn:expr, $path:expr, $key:expr, $case:expr) => {{
        let (txn, path, key): (_, &str, AKey) = (&$txn, $path, $key);
        assert_eq!(answers!(txn, key), answers!(txn, path), "{}", $case);

        let found = txn.key_of(path);
        if let Ok(Some(found)) = found {
            assert_eq!(found, key, "{}", $case);
        }

        // Where the path leads to nothing, or to what its user may not read, so does the key.
        let told = txn.path_of(key).map(|path| path.map(|path| path.to_string()));
        let path = found.map(|found| found.map(|_| String::from(path)));
        assert_eq!(answer(told), answer(path), "{}", $case);
    }};
}

/// Asserts that every read of `r` and of `w`, and of each view of either, answers by the key of each of `a_nodes`
/// as it does by its path. A key that stands out of a view is there as the path of nothing.
fn assert_each_read_alike(r: &ReadTxn, w: Option<&WriteTxn>, a_nodes: &[(String, AKey)], who: &str) {
    for (path, key) in a_nodes {
        // Twice, since a snapshot answers from its caches the second time.
        for _ in 0..2 {
            assert_alike!(r, path, *key, format!("'{path}', {who}"));
        }

        if let Some(w) = w {
            assert_alike!(w, path, *key, format!("'{path}', {who}, in a write"));
        }

        for (root, _) in a_nodes {
            let case = format!("'{path}' in the view of '{root}', {who}");
            let path = below(path, root).unwrap_or("nowhere");
            assert_alike!(r.rooted(root).unwrap(), path, *key, case);

            if let Some(w) = w {
                assert_alike!(w.rooted(root).unwrap(), path, *key, format!("{case}, in a write"));
            }
        }
    }
}

#[test]
fn each_read_answers_by_a_key_as_it_does_by_the_path() {
    let table = ArborDb::create_in_memory().unwrap().open_table("t").unwrap();

    // The root alone stands in a table that nothing was ever written in.
    let root = [(String::new(), AKey::ROOT)];
    assert_eq!(a_nodes(&table.read().unwrap()), root);
    assert_each_read_alike(&table.read().unwrap(), None, &root, "an empty table");

    // It is there, though it has no entry yet: no read of it finds nothing.
    let r = table.read().unwrap();
    for at in [Location::from(APath::root()), Location::from(AKey::ROOT)] {
        assert!(r.ls(&at).unwrap().is_empty());
        #[cfg(feature = "permissions")]
        assert_eq!(r.get_acl(&at, AclClass::User).unwrap(), Rights::None);
    }

    fill(&table);
    let a_nodes = a_nodes(&table.read().unwrap());
    let paths = ["", "empty", "top", "users", "users/ann", "users/team", "users/team/bob"];
    assert_eq!(a_nodes.iter().map(|(path, _)| path).collect::<Vec<_>>(), paths);

    // The snapshot finds nothing in the caches of the table, which the commit retired.
    let w = table.write().unwrap();
    assert_each_read_alike(&table.read().unwrap(), Some(&w), &a_nodes, "an unprotected database");
}

#[test]
fn a_key_stays_with_its_a_node_for_as_long_as_that_one_stands() {
    let table = ArborDb::create_in_memory().unwrap().open_table("t").unwrap();
    fill(&table);

    let w = table.write().unwrap();
    let key_of = |path: &str| w.key_of(path).unwrap().unwrap();
    let path_of = |key: AKey| w.path_of(key).unwrap().map(|path| path.to_string());

    let ann = key_of("users/ann");
    let team = key_of("users/team");
    let bob = key_of("users/team/bob");

    // Moved, alone or in the directory that holds it, over nothing or over another a-node.
    w.mv("users/ann", "users/team/ann").unwrap();
    w.mv("users", "archive/users").unwrap();
    w.mv("archive/users/team/ann", "top").unwrap();
    assert_eq!(path_of(ann).as_deref(), Some("top"));
    assert_eq!(path_of(team).as_deref(), Some("archive/users/team"));
    assert_eq!(path_of(bob).as_deref(), Some("archive/users/team/bob"));
    assert_eq!(w.load(ann).unwrap(), Some(n(1)));

    // Written over, whatever the value, or edited.
    w.store("top", &vec![String::from("another value")]).unwrap();
    w.store("top", &n(10)).unwrap();
    {
        let top: MapMut<'_, i64> = w.fetch_mut("top").unwrap().unwrap();
        top.insert("m", &11).unwrap();
    }
    assert_eq!(key_of("top"), ann);
    assert_eq!(w.get_as::<i64>(ann, "m").unwrap(), Some(11));

    // A copy has a key of its own, and so has each a-node below it.
    w.cp("archive", "copy").unwrap();
    assert_ne!(key_of("copy/users/team/bob"), bob);
    assert_ne!(key_of("copy/users/team"), team);
    assert_eq!(path_of(bob).as_deref(), Some("archive/users/team/bob"));

    // So has what is stored where another a-node stood, a file in place of a directory, or a directory of a file.
    w.rm("top").unwrap();
    w.store("top", &n(12)).unwrap();
    assert_ne!(key_of("top"), ann);
    assert_eq!(path_of(ann), None);
    assert_eq!(w.load::<Fields>(ann).unwrap(), None);

    w.store("archive/users/team", &n(13)).unwrap();
    assert_ne!(key_of("archive/users/team"), team);
    for gone in [team, bob] {
        assert_eq!(path_of(gone), None);
        assert!(!w.exists(gone).unwrap());
    }

    // The keys are those that a snapshot finds once the transaction commits, and none of its own if it does not.
    let kept = key_of("copy/users/team/bob");
    w.commit().unwrap();

    let w = table.write().unwrap();
    w.store("users/eve", &n(14)).unwrap();
    let dropped = w.key_of("users/eve").unwrap().unwrap();
    assert_eq!(w.load(dropped).unwrap(), Some(n(14)));
    drop(w);

    let r = table.read().unwrap();
    assert_eq!(r.load(kept).unwrap(), Some(n(2)));
    assert_eq!(r.load::<Fields>(dropped).unwrap(), None);
    assert_eq!(r.path_of(dropped).unwrap(), None);
}

#[test]
fn a_snapshot_finds_by_a_key_what_stood_there_when_it_began() {
    let table = ArborDb::create_in_memory().unwrap().open_table("t").unwrap();
    fill(&table);

    let before = table.read().unwrap();
    let ann = before.key_of("users/ann").unwrap().unwrap();
    let bob = before.key_of("users/team/bob").unwrap().unwrap();

    let w = table.write().unwrap();
    w.mv("users/ann", "moved/ann").unwrap();
    w.store("moved/ann", &n(10)).unwrap();
    w.rm("users").unwrap();

    // Neither sees what the other does, before the commit nor after it.
    let after_commit = |committed: Option<ReadTxn>| {
        assert_eq!(before.path_of(ann).unwrap(), Some(APath::parse("users/ann").unwrap()));
        assert_eq!(before.load(ann).unwrap(), Some(n(1)));
        assert_eq!(before.load(bob).unwrap(), Some(n(2)));

        if let Some(after) = committed {
            assert_eq!(after.path_of(ann).unwrap(), Some(APath::parse("moved/ann").unwrap()));
            assert_eq!(after.load(ann).unwrap(), Some(n(10)));
            assert_eq!(after.load::<Fields>(bob).unwrap(), None);
        }
    };

    after_commit(None);
    w.commit().unwrap();
    after_commit(Some(table.read().unwrap()));
}

/// Asserts that nothing has `$key` for `$txn`, a transaction or a view.
macro_rules! assert_nothing_has {
    ($key:expr, $txn:expr) => {{
        let (txn, key): (_, AKey) = (&$txn, $key);
        assert_eq!(answers!(txn, key), answers!(txn, "nowhere"));
        assert_eq!(txn.path_of(key).unwrap(), None);

        // Those that need an a-node tell the key, as a read by a path tells the path.
        assert_matches!(txn.ls(key), Err(AdbError::KeyNotFound(told)) if told == key);
        assert_matches!(txn.export_to_json(key, None), Err(AdbError::KeyNotFound(told)) if told == key);
        assert_matches!(txn.export_to_yaml(key), Err(AdbError::KeyNotFound(told)) if told == key);
        #[cfg(feature = "permissions")]
        assert_matches!(txn.get_acl(key, AclClass::User), Err(AdbError::KeyNotFound(told)) if told == key);
    }};
}

/// Asserts that nothing has any of `keys` in the table `t` of `db`, whichever way it is read.
fn assert_nothing_has_any(keys: &[AKey], db: &ArborDb) {
    let table = db.open_table("t").unwrap();

    let r = table.read().unwrap();
    for &key in keys {
        assert_nothing_has!(key, r);
        assert_nothing_has!(key, r.rooted("users").unwrap());
        assert_nothing_has!(key, r.rooted("no such directory").unwrap());
    }

    if db.is_readonly() {
        return;
    }

    let w = table.write().unwrap();
    for &key in keys {
        assert_nothing_has!(key, w);
        assert_nothing_has!(key, w.rooted("users").unwrap());
        assert_nothing_has!(key, w.rooted("no such directory").unwrap());
    }
}

/// A key that no a-node ever had, then two that a removal took from their a-nodes, one of them below the other,
/// then that of an a-node of another table.
fn dead_keys(db: &ArborDb) -> Vec<AKey> {
    let table = db.open_table("t").unwrap();
    let other = db.open_table("other").unwrap();
    fill(&other);

    let w = table.write().unwrap();
    w.store("removed/file", &n(1)).unwrap();
    let mut keys = vec![AKey::generate()];
    keys.extend(["removed", "removed/file"].map(|path| w.key_of(path).unwrap().unwrap()));
    w.commit().unwrap();

    let w = table.write().unwrap();
    w.rm("removed").unwrap();
    w.commit().unwrap();

    keys.push(other.read().unwrap().key_of("top").unwrap().unwrap());

    keys
}

#[test]
fn a_key_that_nothing_has_is_found_nowhere() {
    let db = ArborDb::create_in_memory().unwrap();
    let table = db.open_table("t").unwrap();

    // In a table that nothing was ever written in, then in one that holds a tree.
    let r = table.read().unwrap();
    assert_nothing_has!(AKey::generate(), r);
    drop(r);

    fill(&table);
    assert_nothing_has_any(&dead_keys(&db), &db);
}

#[test]
fn a_view_finds_by_a_key_what_stands_at_its_root_or_below_alone() {
    let table = ArborDb::create_in_memory().unwrap().open_table("t").unwrap();
    fill(&table);

    let r = table.read().unwrap();
    let keys =
        ["", "top", "users", "users/ann", "users/team", "users/team/bob"].map(|path| r.key_of(path).unwrap().unwrap());

    // What a view of `users` tells of the path of each of them, then what one of `users/team` does.
    let path = |path| Some(APath::parse(path).unwrap());
    let of_users = [None, None, path(""), path("ann"), path("team"), path("team/bob")];
    let of_team = [None, None, None, None, path(""), path("bob")];

    let read = |view: RootedRead<'_>| keys.map(|key| view.path_of(key).unwrap());
    assert_eq!(read(r.rooted("users").unwrap()), of_users);
    assert_eq!(read(r.rooted("users/team").unwrap()), of_team);
    assert_eq!(read(r.rooted("users").unwrap().rooted("team").unwrap()), of_team);

    let written = |view: RootedWrite<'_>| keys.map(|key| view.path_of(key).unwrap());
    let w = table.write().unwrap();
    assert_eq!(written(w.rooted("users").unwrap()), of_users);
    assert_eq!(written(w.rooted("users/team").unwrap()), of_team);
    assert_eq!(written(w.rooted("users").unwrap().rooted("team").unwrap()), of_team);

    // Each write of a view takes such a path as it comes.
    let users = w.rooted("users").unwrap();
    let ann = users.key_of("ann").unwrap().unwrap();
    users.mv(users.path_of(ann).unwrap().unwrap(), "team/ann").unwrap();
    assert_eq!(w.path_of(ann).unwrap(), Some(APath::parse("users/team/ann").unwrap()));

    // Once it is moved out of the view, nothing has the key there any more.
    w.mv("users/team/ann", "ann").unwrap();
    assert_nothing_has!(ann, users);
    assert_eq!(w.load(ann).unwrap(), Some(n(1)));
}

#[test]
fn code_that_takes_a_path_or_a_key_takes_a_location() {
    let table = ArborDb::create_in_memory().unwrap().open_table("t").unwrap();
    fill(&table);

    let r = table.read().unwrap();
    let ann = r.key_of("users/ann").unwrap().unwrap();

    for location in [Location::from(ann), Location::from(APath::parse("users/ann").unwrap())] {
        assert_eq!(r.load(&location).unwrap(), Some(n(1)));
        assert_eq!(r.load(location).unwrap(), Some(n(1)));
    }
}

/// What each user of a protected database reads by a key: what it may read by the path, and nothing else.
#[cfg(feature = "permissions")]
mod protected {
    use std::path::Path;

    use redb::{Database, TableDefinition};

    use super::*;
    use crate::raw_entries::{children, directory, entries, file, parent, payload_at, RECORDS_PARENTS, ROOT};

    /// The users, each with the a-nodes of [`protected`] that it may read. The guest gives no name.
    const USERS: [(&str, &[&str]); 3] = [
        (
            "master",
            &[
                "",
                "empty",
                "own",
                "top",
                "users",
                "own/eve",
                "users/ann",
                "users/dan",
                "users/team",
                "users/team/bob",
            ],
        ),
        ("alice", &["", "empty", "own", "top", "users", "own/eve", "users/ann"]),
        ("", &["", "empty", "top", "users", "users/ann"]),
    ];

    /// A handle of the guest on a protected database whose table `t` holds the tree of [`fill`],
    /// where all but the master are refused `users/team`, whose file is open to everyone, then the file `users/dan`.
    /// The directory `own` belongs to `alice`, as the file that it holds, both closed to the other users.
    fn protected() -> ArborDb {
        // A handle that the promotion left behind is one of the guest.
        let guest = ArborDb::create_in_memory().unwrap();
        let master = guest.clone().change_password("master").unwrap();
        master.add_user("alice", "alice", false).unwrap();

        let table = master.open_table("t").unwrap();
        fill(&table);

        let w = table.write().unwrap();
        w.store("users/dan", &n(4)).unwrap();
        w.store("own/eve", &n(5)).unwrap();
        for path in ["own", "own/eve"] {
            w.chown(path, "alice").unwrap();
        }
        for path in ["users/team", "users/dan", "own", "own/eve"] {
            w.set_acl(path, AclClass::Other, Rights::None).unwrap();
        }
        w.commit().unwrap();

        guest
    }

    /// The database of `guest`, as `user` opens it.
    fn open_as(guest: &ArborDb, user: &str) -> ArborDb {
        match user {
            "" => guest.clone(),
            user => guest.clone().with_authentication(user, user).unwrap(),
        }
    }

    #[test]
    fn each_user_reads_by_a_key_what_it_reads_by_the_path() {
        let guest = protected();
        let a_nodes = {
            let table = open_as(&guest, "master").open_table("t").unwrap();

            a_nodes(&table.read().unwrap())
        };

        for (user, readable) in USERS {
            let db = open_as(&guest, user);
            let table = db.open_table("t").unwrap();
            let r = table.read().unwrap();

            let found = a_nodes.iter().filter(|(_, key)| match r.exists(key) {
                Ok(exists) => exists,
                Err(error) => {
                    assert_matches!(error, AdbError::PermissionDenied(_));

                    false
                }
            });
            assert_eq!(found.map(|(path, _)| path).collect::<Vec<_>>(), readable, "'{user}'");

            let w = (!db.is_readonly()).then(|| table.write().unwrap());
            assert_each_read_alike(&table.read().unwrap(), w.as_ref(), &a_nodes, &format!("'{user}'"));
        }
    }

    #[test]
    fn a_key_that_nothing_has_is_found_nowhere_whoever_reads() {
        let guest = protected();
        let dead = dead_keys(&open_as(&guest, "master"));

        for (user, _) in USERS {
            assert_nothing_has_any(&dead, &open_as(&guest, user));
        }
    }

    #[test]
    fn a_view_tells_nothing_of_what_a_directory_closed_to_its_user_holds() {
        let guest = protected();
        let master = open_as(&guest, "master").open_table("t").unwrap();
        let r = master.read().unwrap();
        let key_of = |path: &str| r.key_of(path).unwrap().unwrap();
        let (team, bob, ann) = (key_of("users/team"), key_of("users/team/bob"), key_of("users/ann"));

        let r = open_as(&guest, "alice").open_table("t").unwrap().read().unwrap();

        // A view of that directory refuses every key but its own, whether it holds the a-node or not,
        // as it refuses every path.
        let closed = r.rooted("users/team").unwrap();
        for key in [bob, ann, AKey::ROOT, AKey::generate()] {
            assert_matches!(closed.exists(key), Err(AdbError::PermissionDenied(_)), "{key}");
            assert_matches!(closed.path_of(key), Err(AdbError::PermissionDenied(_)), "{key}");
        }
        assert_matches!(closed.exists("nowhere"), Err(AdbError::PermissionDenied(_)));

        // What stands out of a view is not there, may the user read it or not.
        let own = r.rooted("own").unwrap();
        for key in [team, bob, ann] {
            assert!(!own.exists(key).unwrap());
            assert_eq!(own.path_of(key).unwrap(), None);
        }
    }

    #[test]
    fn a_change_of_the_rights_reaches_the_reads_by_a_key_of_its_own_transaction() {
        let guest = protected();
        let alice = open_as(&guest, "alice").open_table("t").unwrap();
        let w = alice.write().unwrap();
        let eve = w.key_of("own/eve").unwrap().unwrap();
        assert_eq!(w.load(eve).unwrap(), Some(n(5)));

        // The transaction remembers what it checked, until it changes the rights itself.
        w.set_acl("own", AclClass::User, Rights::None).unwrap();
        assert_matches!(w.load::<Fields>(eve), Err(AdbError::PermissionDenied(_)));
        assert_matches!(w.path_of(eve), Err(AdbError::PermissionDenied(_)));
    }

    /// Asserts that each read of `$txn`, a transaction or a view, by `$key`, that of a file, finds an altered a-node.
    macro_rules! assert_tampered {
        ($txn:expr, $key:expr, $case:expr) => {{
            let (txn, key, case): (_, AKey, _) = (&$txn, $key, $case);
            let fetched: AdbResult<Option<Map<'static, i64>>> = txn.fetch(key);

            for (read, answer) in [
                ("load", txn.load::<Fields>(key).map(drop)),
                ("load_value", txn.load_value(key).map(drop)),
                ("fetch", fetched.map(drop)),
                ("get", txn.get(key, "n").map(drop)),
                ("get_as", txn.get_as::<i64>(key, "n").map(drop)),
                ("kind", txn.kind(key).map(drop)),
                ("exists", txn.exists(key).map(drop)),
                ("ls", txn.ls(key).map(drop)),
                ("export_to_json", txn.export_to_json(key, None).map(drop)),
                ("export_to_yaml", txn.export_to_yaml(key).map(drop)),
            ] {
                assert_matches!(answer, Err(AdbError::Tampered(_)), "{read}, {case}");
            }
        }};
    }

    /// Has `edit` alter the entries of the table `t` of the database file at `path`,
    /// as whoever may write the file can, but has no key to seal them.
    fn alter(path: &Path, edit: impl FnOnce(&mut BTreeMap<u128, Vec<u8>>)) {
        let mut altered = entries(path, "t");
        edit(&mut altered);

        let db = Database::open(path).unwrap();
        let txn = db.begin_write().unwrap();
        {
            let mut table = txn.open_table(TableDefinition::<u128, &[u8]>::new("t")).unwrap();
            for (akey, entry) in altered {
                table.insert(akey, entry.as_slice()).unwrap();
            }
        }
        txn.commit().unwrap();
    }

    /// Alters the entries of a table, whose directories `aside`, `closed` and `open` have the three keys.
    type Alteration = fn(&mut BTreeMap<u128, Vec<u8>>, [u128; 3]);

    #[test]
    fn what_was_altered_outside_the_library_is_found_out_by_a_key() {
        // What each alteration changes, the path of the file that is read by its key,
        // and whether its own entry stays as it was sealed.
        let alterations: [(&str, &str, bool, Alteration); 4] = [
            ("the value", "open/ann", false, |entries, [.., open]| {
                let (_, ann) = children(&entries[&open])[0];

                *entries.get_mut(&ann).unwrap().last_mut().unwrap() ^= 1;
            }),
            // The names that a directory holds end its entry.
            ("its name", "open/ann", true, |entries, [.., open]| {
                *entries.get_mut(&open).unwrap().last_mut().unwrap() ^= 1;
            }),
            // A view of `open` does not find the file, but tells that what leads there was altered.
            (
                "its name, out of the view",
                "aside/dan",
                true,
                |entries, [aside, ..]| {
                    *entries.get_mut(&aside).unwrap().last_mut().unwrap() ^= 1;
                },
            ),
            // A move out of the closed directory, everything of which is forged but the seals.
            (
                "its directory",
                "closed/bob",
                !RECORDS_PARENTS,
                |entries, [_, closed, open]| {
                    let (_, ann) = children(&entries[&open])[0];
                    let (_, bob) = children(&entries[&closed])[0];
                    let value = entries[&bob][payload_at(&entries[&bob])..].to_vec();

                    entries.insert(closed, directory(ROOT, &[]));
                    entries.insert(open, directory(ROOT, &[("ann", ann), ("bob", bob)]));
                    entries.insert(bob, file(open, &value));
                    assert_eq!(parent(&entries[&bob]), RECORDS_PARENTS.then_some(open));
                },
            ),
        ];

        for (what, at, is_sound, alteration) in alterations {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("db.redb");

            let key = {
                let master = ArborDb::create(&path).unwrap().change_password("master").unwrap();
                master.add_user("alice", "alice", false).unwrap();

                let w = master.open_table("t").unwrap().write().unwrap();
                w.store("open/ann", &n(1)).unwrap();
                w.store("closed/bob", &n(2)).unwrap();
                w.store("aside/dan", &n(3)).unwrap();
                w.set_acl("closed", AclClass::Other, Rights::None).unwrap();

                let key = w.key_of(at).unwrap().unwrap();
                w.commit().unwrap();

                key
            };

            alter(&path, |entries| {
                let dirs: Vec<u128> = children(&entries[&ROOT]).iter().map(|(_, dir)| *dir).collect();

                alteration(entries, dirs.try_into().unwrap());
            });

            let guest = ArborDb::open(&path).unwrap();
            for (user, _) in USERS {
                let case = format!("{what}, '{user}'");
                let db = open_as(&guest, user);
                let table = db.open_table("t").unwrap();

                let r = table.read().unwrap();
                assert_matches!(r.path_of(key), Err(AdbError::Tampered(_)), "{case}");
                assert_tampered!(r.rooted("open").unwrap(), key, &case);

                let w = (!db.is_readonly()).then(|| table.write().unwrap());
                if let Some(w) = &w {
                    assert_matches!(w.path_of(key), Err(AdbError::Tampered(_)), "{case}");
                    assert_tampered!(w.rooted("open").unwrap(), key, &case);
                }

                // To the master, whom no directory refuses, the key leads straight to the entry of the file.
                if user == "master" && is_sound {
                    assert!(r.load::<Fields>(key).unwrap().is_some(), "{case}");
                    assert!(w.unwrap().load::<Fields>(key).unwrap().is_some(), "{case}");
                    continue;
                }

                assert_tampered!(r, key, &case);
                if let Some(w) = &w {
                    assert_tampered!(w, key, &case);
                }
            }
        }
    }
}
