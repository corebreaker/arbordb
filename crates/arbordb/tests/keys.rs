//! The key of an a-node ([`AKey`]), and the link to one ([`FKey`]): each read takes either in place of a path,
//! and finds what has the key wherever it stands.
//!
//! A read by a key answers as the read by the path does, through a snapshot, a writer, or a view of either,
//! and asks for the same rights. So does a read by a link, through a transaction of any table.
//! A key or a link that leads to nothing, or to what stands out of a view, is as a path where nothing stands:
//! the read answers `None`, or fails, with [`KeyNotFound`](AdbError::KeyNotFound) by the one,
//! and with [`LinkedValueNotFound`](AdbError::LinkedValueNotFound) by the other.
//!
//! `recorded_parents.rs` compares the path that each key tells with the one where its a-node stands,
//! whatever change put it there, and `older_databases.rs` does so in a database that ArborDb 1.0 created.
//! `followed_links.rs` tells where a link leads, whatever becomes of its value, and of its table.

use std::{assert_matches, collections::BTreeMap, fmt::Debug};

use uuid::Uuid;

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
    FKey,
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

/// The link to the a-node of `key` in the table `t`: a text tells one of a directory too, which no transaction makes.
fn link_to(key: AKey) -> FKey<Fields> {
    format!("fkey:t:{}", Uuid::from(key)).parse().unwrap()
}

/// What tells the a-node of `key`, one of the table `t`, in place of its path: the key, then the link.
fn locations(key: AKey) -> [Location; 2] {
    [Location::from(key), Location::from(link_to(key))]
}

/// The failure of a read by a link to `key`, which finds nothing in the table `table`,
/// or finds no table where that is `None`.
fn dead_link(table: Option<&str>, key: AKey) -> AdbError {
    AdbError::LinkedValueNotFound {
        table: table.map(String::from),
        key,
    }
}

/// What `read` answers, as text, or why it fails, but for the place that its error tells.
fn answer<T: Debug>(read: AdbResult<T>) -> Result<String, &'static str> {
    match read {
        Ok(answer) => Ok(format!("{answer:?}")),
        Err(
            AdbError::ValueNotFound(_)
            | AdbError::KeyNotFound(_)
            | AdbError::LinkedValueNotFound {
                ..
            },
        ) => Err("nothing is there"),
        Err(AdbError::CannotAccess(_)) => Err("an a-node of the other kind is there"),
        Err(AdbError::PermissionDenied(_)) => Err("the user may not read there"),
        Err(error) => panic!("{error}"),
    }
}

/// What each read of `$txn`, a transaction or a view, answers at `$at`, a path, a key or a link,
/// beside the name of the read.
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
            ("link", answer(txn.link::<Fields>(at))),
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

/// Asserts that `$txn`, a transaction of the table `t` or a view of one, answers by `$key`, and by the link to it,
/// as it does by `$path`: each of its reads, then `key_of` and `path_of`, each of which tells the one from the other.
macro_rules! assert_alike {
    ($txn:expr, $path:expr, $key:expr, $case:expr) => {{
        let (txn, path, key): (_, &str, AKey) = (&$txn, $path, $key);
        let by_path = answers!(txn, path);

        // Where the path leads to nothing, or to what its user may not read, so does the key.
        let found = txn.key_of(path);
        if let Ok(Some(found)) = found {
            assert_eq!(found, key, "{}", $case);
        }
        let found = answer(found.map(|found| found.map(|_| String::from(path))));

        for at in [Location::from(APath::parse(path).unwrap())]
            .into_iter()
            .chain(locations(key))
        {
            assert_eq!(answers!(txn, &at), by_path, "{at}, {}", $case);

            let told = txn.path_of(&at).map(|path| path.map(|path| path.to_string()));
            assert_eq!(answer(told), found, "{at}, {}", $case);
        }
    }};
}

/// Asserts that every read of `r` and of `w`, and of each view of either, answers by the key of each of `a_nodes`,
/// and by the link to it, as it does by its path. A key that stands out of a view is there as the path of nothing.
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

/// Asserts that every read of a transaction of another table of `db` answers by the link to each of `a_nodes`
/// as one of the table `t`, which holds them, does by its path. No view finds any of them there.
fn assert_each_read_alike_from_another_table(db: &ArborDb, a_nodes: &[(String, AKey)], who: &str) {
    /// Asserts so of `$txn`, a transaction of another table, for the link `$link`:
    /// the reads by the path answer `$by_path`.
    macro_rules! assert_alike_from_there {
        ($txn:expr, $link:expr, $by_path:expr, $case:expr) => {{
            let (txn, link, case) = (&$txn, &$link, $case);
            let whole = txn.rooted("").unwrap();

            // Twice, since a transaction answers from what it keeps of that table the second time.
            for _ in 0..2 {
                assert_eq!(answers!(txn, link), $by_path, "{case}");
                assert_eq!(
                    answers!(whole, link),
                    answers!(txn, "nowhere"),
                    "{case}, through a view"
                );
            }

            // No path of this table leads there.
            for told in [txn.path_of(link), whole.path_of(link)] {
                assert_matches!(told, Err(AdbError::CannotAccess(_)), "{case}");
            }
        }};
    }

    let own = db.open_table("t").unwrap().read().unwrap();
    let other = db.open_table("other").unwrap();
    let r = other.read().unwrap();
    let w = (!db.is_readonly()).then(|| other.write().unwrap());

    for (path, key) in a_nodes {
        let (by_path, link) = (answers!(own, path.as_str()), link_to(*key));

        assert_alike_from_there!(r, link, by_path, format!("'{path}', {who}"));
        if let Some(w) = &w {
            assert_alike_from_there!(w, link, by_path, format!("'{path}', {who}, in a write"));
        }
    }
}

#[test]
fn each_read_answers_by_a_key_or_by_a_link_as_it_does_by_the_path() {
    let db = ArborDb::create_in_memory().unwrap();
    let table = db.open_table("t").unwrap();

    // The root alone stands in a table that nothing was ever written in.
    // It is there, though it has no entry yet: no read of it finds nothing, by its path or by its key.
    let r = table.read().unwrap();
    assert_eq!(a_nodes(&r), [(String::new(), AKey::ROOT)]);
    for at in [Location::from(APath::root()), Location::from(AKey::ROOT)] {
        assert_eq!(answers!(r, &at), answers!(r, ""));
        assert_eq!(answers!(r.rooted("").unwrap(), &at), answers!(r, ""));
        assert_eq!(r.path_of(&at).unwrap(), Some(APath::root()));

        assert!(r.ls(&at).unwrap().is_empty());
        #[cfg(feature = "permissions")]
        assert_eq!(r.get_acl(&at, AclClass::User).unwrap(), Rights::None);
    }

    drop(r);

    fill(&table);
    let a_nodes = a_nodes(&table.read().unwrap());
    let paths = ["", "empty", "top", "users", "users/ann", "users/team", "users/team/bob"];
    assert_eq!(a_nodes.iter().map(|(path, _)| path).collect::<Vec<_>>(), paths);

    // The snapshot finds nothing in the caches of the table, which the commit retired.
    let w = table.write().unwrap();
    assert_each_read_alike(&table.read().unwrap(), Some(&w), &a_nodes, "an unprotected database");
    drop(w);

    // The other table is not there yet, then it is.
    assert_each_read_alike_from_another_table(&db, &a_nodes, "from no table");
    fill(&db.open_table("other").unwrap());
    assert_each_read_alike_from_another_table(&db, &a_nodes, "from a table");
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

/// Asserts that `$at`, a key or a link, leads to nothing for `$txn`, a transaction or a view:
/// each read that needs an a-node there fails with `$failure`, which tells the one or the other.
macro_rules! assert_leads_nowhere {
    ($txn:expr, $at:expr, $failure:expr) => {{
        let (txn, at, failure): (_, &Location, AdbError) = (&$txn, &$at, $failure);
        assert_eq!(answers!(txn, at), answers!(txn, "nowhere"), "{at}");

        for (read, failed) in [
            ("ls", txn.ls(at).map(drop)),
            ("export_to_json", txn.export_to_json(at, None).map(drop)),
            ("export_to_yaml", txn.export_to_yaml(at).map(drop)),
            #[cfg(feature = "permissions")]
            ("get_acl", txn.get_acl(at, AclClass::User).map(drop)),
        ] {
            assert_eq!(format!("{:?}", failed.unwrap_err()), format!("{failure:?}"), "{read}");
        }
    }};
}

/// Asserts that nothing has `$key` for `$txn`, a transaction of the table `t` or a view of one:
/// neither the key nor the link leads anywhere.
macro_rules! assert_nothing_has {
    ($key:expr, $txn:expr) => {{
        let (txn, key): (_, AKey) = (&$txn, $key);
        let [by_key, by_link] = locations(key);

        assert_leads_nowhere!(txn, by_key, AdbError::KeyNotFound(key));
        assert_leads_nowhere!(txn, by_link, dead_link(Some("t"), key));
        for at in [by_key, by_link] {
            assert_eq!(txn.path_of(&at).unwrap(), None, "{at}");
        }
    }};
}

/// Asserts that nothing has any of `keys` in the table `t` of `db`, whichever way it is read.
fn assert_nothing_has_any(keys: &[AKey], db: &ArborDb) {
    let [table, other] = ["t", "other"].map(|name| db.open_table(name).unwrap());

    // From another table, a dead link has no path either.
    let r = table.read().unwrap();
    let from_other = other.read().unwrap();
    for &key in keys {
        assert_nothing_has!(key, r);
        assert_nothing_has!(key, r.rooted("users").unwrap());
        assert_nothing_has!(key, r.rooted("no such directory").unwrap());

        assert_leads_nowhere!(from_other, Location::from(link_to(key)), dead_link(Some("t"), key));
        assert_matches!(from_other.path_of(link_to(key)), Err(AdbError::CannotAccess(_)));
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
    drop(w);

    let w = other.write().unwrap();
    for &key in keys {
        assert_leads_nowhere!(w, Location::from(link_to(key)), dead_link(Some("t"), key));
        assert_matches!(w.path_of(link_to(key)), Err(AdbError::CannotAccess(_)));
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

    // In a table that nothing was ever written in, where a link does not lead even to the root,
    // since the database holds no such table yet.
    let r = table.read().unwrap();
    let from_other = db.open_table("other").unwrap().read().unwrap();
    let key = AKey::generate();
    assert_leads_nowhere!(r, Location::from(key), AdbError::KeyNotFound(key));
    assert_eq!(r.path_of(key).unwrap(), None);
    for key in [key, AKey::ROOT] {
        for r in [&r, &from_other] {
            assert_leads_nowhere!(r, Location::from(link_to(key)), dead_link(None, key));
        }
    }
    drop((r, from_other));

    // Then in one that holds a tree.
    fill(&table);
    assert_nothing_has_any(&dead_keys(&db), &db);
}

/// The root of a table has no entry before anything is stored there, and a link, which only a text tells,
/// leads to what has one: what it finds depends on the version that is read alone.
#[test]
fn a_link_to_the_root_of_a_table_finds_nothing_until_something_is_stored_there() {
    let root = Location::from(link_to(AKey::ROOT));

    for is_known in [false, true] {
        let db = ArborDb::create_in_memory().unwrap();
        let [table, other] = ["t", "other"].map(|name| db.open_table(name).unwrap());
        fill(&other);
        let before = [&table, &other].map(|table| table.read().unwrap());

        // A writer creates the table, which only reads there.
        let w = table.write().unwrap();
        assert_leads_nowhere!(w, root, dead_link(Some("t"), AKey::ROOT));
        w.commit().unwrap();
        let empty = [&table, &other].map(|table| table.read().unwrap());

        // Then another one fills it, and a third one goes there by a link, or none does.
        fill(&table);
        if is_known {
            assert!(other.read().unwrap().exists(&root).unwrap());
        }

        for r in &before {
            assert_leads_nowhere!(r, root, dead_link(None, AKey::ROOT));
        }
        for r in &empty {
            assert_leads_nowhere!(r, root, dead_link(Some("t"), AKey::ROOT));
        }
    }
}

#[test]
fn a_view_finds_by_a_key_or_by_a_link_what_stands_at_its_root_or_below_alone() {
    let table = ArborDb::create_in_memory().unwrap().open_table("t").unwrap();
    fill(&table);

    let r = table.read().unwrap();
    let keys =
        ["", "top", "users", "users/ann", "users/team", "users/team/bob"].map(|path| r.key_of(path).unwrap().unwrap());

    // What a view of `users` tells of the path of each of them, then what one of `users/team` does.
    let path = |path| Some(APath::parse(path).unwrap());
    let of_users = [None, None, path(""), path("ann"), path("team"), path("team/bob")];
    let of_team = [None, None, None, None, path(""), path("bob")];

    // By the key, then by the link.
    let w = table.write().unwrap();
    for by in [0, 1] {
        let read = |view: RootedRead<'_>| keys.map(|key| view.path_of(&locations(key)[by]).unwrap());
        assert_eq!(read(r.rooted("users").unwrap()), of_users);
        assert_eq!(read(r.rooted("users/team").unwrap()), of_team);
        assert_eq!(read(r.rooted("users").unwrap().rooted("team").unwrap()), of_team);

        let written = |view: RootedWrite<'_>| keys.map(|key| view.path_of(&locations(key)[by]).unwrap());
        assert_eq!(written(w.rooted("users").unwrap()), of_users);
        assert_eq!(written(w.rooted("users/team").unwrap()), of_team);
        assert_eq!(written(w.rooted("users").unwrap().rooted("team").unwrap()), of_team);
    }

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
fn code_that_takes_a_path_a_key_or_a_link_takes_a_location() {
    let table = ArborDb::create_in_memory().unwrap().open_table("t").unwrap();
    fill(&table);

    let r = table.read().unwrap();
    let ann = r.key_of("users/ann").unwrap().unwrap();
    let link: FKey = r.link(ann).unwrap().unwrap();

    for location in [
        Location::from(APath::parse("users/ann").unwrap()),
        Location::from(ann),
        Location::from(&link),
        Location::from(link),
    ] {
        assert_eq!(r.load(&location).unwrap(), Some(n(1)));
        assert_eq!(r.load(location).unwrap(), Some(n(1)));
    }
}

/// What each user of a protected database reads by a key, or by a link: what it may read by the path, and nothing else.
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
    fn each_user_reads_by_a_key_or_by_a_link_what_it_reads_by_the_path() {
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
            drop(w);
            assert_each_read_alike_from_another_table(&db, &a_nodes, &format!("'{user}', from another table"));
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
        for at in [bob, ann, AKey::ROOT, AKey::generate()].into_iter().flat_map(locations) {
            assert_matches!(closed.exists(&at), Err(AdbError::PermissionDenied(_)), "{at}");
            assert_matches!(closed.path_of(&at), Err(AdbError::PermissionDenied(_)), "{at}");
        }
        assert_matches!(closed.exists("nowhere"), Err(AdbError::PermissionDenied(_)));

        // What stands out of a view is not there, may the user read it or not.
        let own = r.rooted("own").unwrap();
        for at in [team, bob, ann].into_iter().flat_map(locations) {
            assert!(!own.exists(&at).unwrap(), "{at}");
            assert_eq!(own.path_of(&at).unwrap(), None, "{at}");
        }
    }

    #[test]
    fn a_change_of_the_rights_reaches_the_reads_by_a_key_or_by_a_link_of_its_own_transaction() {
        let guest = protected();
        let alice = open_as(&guest, "alice").open_table("t").unwrap();
        let w = alice.write().unwrap();
        let eve = locations(w.key_of("own/eve").unwrap().unwrap());
        for at in &eve {
            assert_eq!(w.load(at).unwrap(), Some(n(5)), "{at}");
        }

        // The transaction remembers what it checked, until it changes the rights itself.
        w.set_acl("own", AclClass::User, Rights::None).unwrap();
        for at in &eve {
            assert_matches!(w.load::<Fields>(at), Err(AdbError::PermissionDenied(_)), "{at}");
            assert_matches!(w.path_of(at), Err(AdbError::PermissionDenied(_)), "{at}");
        }
    }

    /// Asserts that each read of `$txn`, a transaction or a view, by `$at`, the key of a file or the link to it,
    /// finds an altered a-node.
    macro_rules! assert_tampered {
        ($txn:expr, $at:expr, $case:expr) => {{
            let (txn, at, case): (_, &Location, _) = (&$txn, $at, $case);
            let fetched: AdbResult<Option<Map<'static, i64>>> = txn.fetch(at);

            for (read, answer) in [
                ("load", txn.load::<Fields>(at).map(drop)),
                ("load_value", txn.load_value(at).map(drop)),
                ("fetch", fetched.map(drop)),
                ("get", txn.get(at, "n").map(drop)),
                ("get_as", txn.get_as::<i64>(at, "n").map(drop)),
                ("kind", txn.kind(at).map(drop)),
                ("exists", txn.exists(at).map(drop)),
                ("ls", txn.ls(at).map(drop)),
                ("export_to_json", txn.export_to_json(at, None).map(drop)),
                ("export_to_yaml", txn.export_to_yaml(at).map(drop)),
                ("link", txn.link::<Fields>(at).map(drop)),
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
    fn what_was_altered_outside_the_library_is_found_out_by_a_key_or_by_a_link() {
        // What each alteration changes, the path of the file that is read by its key, or by the link to it,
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

            // From the table of the file, by its key and by the link, then from another table, by the link alone.
            let guest = ArborDb::open(&path).unwrap();
            let told = locations(key);
            for ((user, _), from) in USERS
                .into_iter()
                .flat_map(|user| ["t", "other"].map(|from| (user, from)))
            {
                let db = open_as(&guest, user);
                let table = db.open_table(from).unwrap();
                let r = table.read().unwrap();
                let w = (!db.is_readonly()).then(|| table.write().unwrap());

                for at in if from == "t" { &told[..] } else { &told[1..] } {
                    let case = format!("{what}, '{user}', by {at} from '{from}'");

                    if from == "t" {
                        assert_matches!(r.path_of(at), Err(AdbError::Tampered(_)), "{case}");
                        assert_tampered!(r.rooted("open").unwrap(), at, &case);

                        if let Some(w) = &w {
                            assert_matches!(w.path_of(at), Err(AdbError::Tampered(_)), "{case}");
                            assert_tampered!(w.rooted("open").unwrap(), at, &case);
                        }
                    }

                    // To the master, whom no directory refuses, either leads straight to the entry of the file.
                    if user == "master" && is_sound {
                        assert!(r.load::<Fields>(at).unwrap().is_some(), "{case}");
                        assert!(w.as_ref().unwrap().load::<Fields>(at).unwrap().is_some(), "{case}");
                        continue;
                    }

                    assert_tampered!(r, at, &case);
                    if let Some(w) = &w {
                        assert_tampered!(w, at, &case);
                    }
                }
            }
        }
    }
}
