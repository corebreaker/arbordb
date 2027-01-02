//! A database that ArborDb 1.0.0 created opens as it is, and keeps its format whatever is written there:
//! no entry of it records the directory that holds its a-node, as each one of a new database does,
//! and each value is laid out as ArborDb 1.0.0 reads it.
//! A key leads to its a-node there all the same, through one pass over the table.
//!
//! ArborDb 1.0.0 itself wrote the two files of the folder `databases`. Each holds, in the table `t`:
//!
//! - at `users/ann` and `users/bob`, what [`user`] makes of `Ann`, 41 years old, tagged `admin` and `staff`, and of
//!   `Bob`, 30 years old, with no tag, which the index `by_age` of the pattern `users/*` orders by their age;
//! - at `a/b/c/deep`, the number 7, and at `top`, the text `at the root`;
//! - a directory with nothing in it, `empty`;
//!
//! then the boolean `true` at `notes/first`, in the table `other`.
//! `1.0.0-protected.arbordb` is protected by the password `master-pw`.
//! It has a user, `alice`, of the password `alice-pw`, to whom `users/bob` and the directory `a/b` are closed.

mod counting;
mod raw_entries;

use std::{
    collections::BTreeMap,
    fs,
    net::SocketAddr,
    path::{Path, PathBuf},
    time::Duration,
};

use redb::{Database, ReadableDatabase, ReadableTable, TableDefinition};
use tempfile::TempDir;

use arbordb::{
    data::{Leaf, LeafMut, Scalar},
    entry::EntryKind,
    export::{JsonExporter, YamlExporter},
    path::{APath, Location},
    txn::{ReadTxn, RootedRead, WriteTxn},
    ArborDb,
    FKey,
    Value,
};

#[cfg(feature = "permissions")]
use arbordb::acl::{AclClass, Rights};

use counting::asked;

/// A copy of the file `name` of the folder `databases`, in a folder of its own, for a test to write in it.
fn copy_of(name: &str) -> (TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("db.redb");

    let databases = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/databases");
    fs::copy(databases.join(name), &path).unwrap();

    (dir, path)
}

/// The value of a text.
fn text(text: &str) -> Value {
    Value::Leaf(Scalar::Str(String::from(text)))
}

/// The value of a number.
fn number(n: i64) -> Value {
    Value::Leaf(Scalar::I64(n))
}

/// The value of a user.
fn user(name: &str, age: i64, tags: &[&str]) -> Value {
    Value::Node(BTreeMap::from([
        (String::from("name"), text(name)),
        (String::from("age"), number(age)),
        (
            String::from("tags"),
            Value::List(tags.iter().map(|tag| text(tag)).collect()),
        ),
    ]))
}

/// The names that `r` lists in directory `dir`.
fn names(r: &ReadTxn, dir: &str) -> Vec<String> {
    r.ls(dir)
        .unwrap()
        .iter()
        .map(|entry| String::from(entry.name()))
        .collect()
}

/// The paths of the values that `r` finds through the index of the ages, from the least one.
fn by_age(r: &ReadTxn) -> Vec<String> {
    let paths = r.query("by_age").run_paths().unwrap();

    paths.iter().map(APath::to_string).collect()
}

/// Writes the function `$assert_found`, which checks that a `$txn` finds by its key, and by the link to it,
/// each a-node of the directory `dir`, and below it, at its path.
macro_rules! assert_found_by_keys {
    ($assert_found:ident, $txn:ty) => {
        #[track_caller]
        fn $assert_found(txn: &$txn, dir: &str) {
            for entry in txn.ls(dir).unwrap() {
                let path = APath::parse(&format!("{dir}/{}", entry.name())).unwrap();
                assert_eq!(txn.key_of(&path).unwrap(), Some(entry.key()), "{path}");
                assert_eq!(txn.path_of(entry.key()).unwrap().as_ref(), Some(&path));

                // Through a view, a read looks for the directories that lead there.
                let view = txn.rooted(dir).unwrap();
                assert_eq!(view.kind(entry.key()).unwrap(), Some(entry.kind()), "{path}");

                match entry.kind() {
                    EntryKind::Dir => $assert_found(txn, &path.to_string()),
                    EntryKind::File => {
                        let value = txn.load_value(&path).unwrap();
                        assert_eq!(view.load_value(entry.key()).unwrap(), value, "{path}");

                        let link: FKey = view.link(entry.key()).unwrap().unwrap();
                        assert_eq!(view.load_value(&link).unwrap(), value, "{path}");
                        assert_eq!(txn.load_value(&link).unwrap(), value, "{path}");
                        assert_eq!(txn.path_of(&link).unwrap().as_ref(), Some(&path));
                    }
                }
            }
        }
    };
}

assert_found_by_keys!(assert_found_by_keys, ReadTxn);
assert_found_by_keys!(assert_found_by_keys_in_a_write, WriteTxn);

/// Checks that `db` holds what ArborDb 1.0.0 wrote in either file.
#[track_caller]
fn assert_as_written(db: &ArborDb) {
    assert_eq!(db.list_tables().unwrap(), ["other", "t"]);

    let other = db.open_table("other").unwrap().read().unwrap();
    assert_eq!(other.load::<bool>("notes/first").unwrap(), Some(true));

    let r = db.open_table("t").unwrap().read().unwrap();
    assert_found_by_keys(&r, "");
    assert_eq!(names(&r, ""), ["a", "empty", "top", "users"]);
    assert_eq!(names(&r, "users"), ["ann", "bob"]);
    assert!(names(&r, "empty").is_empty());

    assert_eq!(
        r.load_value("users/ann").unwrap(),
        Some(user("Ann", 41, &["admin", "staff"]))
    );
    assert_eq!(r.load_value("users/bob").unwrap(), Some(user("Bob", 30, &[])));
    assert_eq!(r.load::<i64>("a/b/c/deep").unwrap(), Some(7));
    assert_eq!(r.get_as::<String>("top", "").unwrap().as_deref(), Some("at the root"));

    assert_eq!(by_age(&r), ["users/bob", "users/ann"]);
}

/// Writes in `db`, in every way that writes the entry of an a-node, then checks what a snapshot reads there.
/// Each transaction finds each a-node by its key before it commits.
fn write_everywhere(db: &ArborDb) {
    let table = db.open_table("t").unwrap();
    let is_indexed = table.has_index("by_age").unwrap();

    {
        let w = table.write().unwrap();
        w.store_value("users/cid", &user("Cid", 35, &["new"])).unwrap();
        w.store_value("a/new/deep", &number(8)).unwrap();
        w.mkdir("empty/no more").unwrap();
        w.mv("users/bob", "a/b/bob").unwrap();
        w.mv("a/b/c", "empty/c").unwrap();
        w.cp("users", "a/users").unwrap();
        w.rm("users/ann").unwrap();

        // One of them is patched in place, and the other one encoded again.
        let deep: LeafMut<'_, i64> = w.fetch_mut("empty/c/deep").unwrap().unwrap();
        deep.set(&70).unwrap();
        let top: LeafMut<'_, String> = w.fetch_mut("top").unwrap().unwrap();
        top.set(&String::from("still at the root")).unwrap();
        drop((deep, top));

        assert_found_by_keys_in_a_write(&w, "");
        w.commit().unwrap();
    }

    {
        let w = db.open_table("other").unwrap().write().unwrap();
        w.store("notes/second", &false).unwrap();
        w.mv("notes/first", "archive/first").unwrap();
        w.mv("archive", "notes/archive").unwrap();
        w.cp("notes", "copy").unwrap();

        assert_found_by_keys_in_a_write(&w, "");
        w.commit().unwrap();
    }

    let r = table.read().unwrap();
    assert_found_by_keys(&r, "");
    assert_eq!(names(&r, "a"), ["b", "new", "users"]);
    assert_eq!(names(&r, "a/users"), ["ann", "cid"]);
    assert_eq!(names(&r, "empty"), ["c", "no more"]);
    assert_eq!(names(&r, "users"), ["cid"]);

    assert_eq!(r.load::<String>("top").unwrap().as_deref(), Some("still at the root"));
    assert_eq!(r.load::<i64>("a/new/deep").unwrap(), Some(8));
    assert_eq!(r.load::<i64>("empty/c/deep").unwrap(), Some(70));
    assert_eq!(r.load_value("a/b/bob").unwrap(), Some(user("Bob", 30, &[])));
    assert_eq!(
        r.load_value("a/users/ann").unwrap(),
        Some(user("Ann", 41, &["admin", "staff"]))
    );
    if is_indexed {
        assert_eq!(by_age(&r), ["users/cid"]);
    }

    let r = db.open_table("other").unwrap().read().unwrap();
    assert_found_by_keys(&r, "");
    for dir in ["notes", "copy"] {
        assert_eq!(names(&r, dir), ["archive", "second"]);
        assert_eq!(r.load::<bool>(format!("{dir}/archive/first")).unwrap(), Some(true));
    }
}

/// Checks that the database file at `path` is still of the format of ArborDb 1.0.
#[track_caller]
fn assert_of_the_first_format(path: &Path) {
    {
        let metadata = TableDefinition::<&str, &[u8]>::new("$metadata");
        let db = Database::open(path).unwrap();
        let metadata = db.begin_read().unwrap().open_table(metadata).unwrap();
        let version = metadata.get("format_version").unwrap().unwrap();

        assert_eq!(version.value(), 1_u64.to_be_bytes());
    }

    for table in ["other", "t"] {
        let entries = raw_entries::entries(path, table);
        raw_entries::assert_tree(&entries, false, table);

        for (akey, entry) in entries.iter().filter(|(_, entry)| raw_entries::is_file(entry)) {
            let layout = entry[raw_entries::payload_at(entry)];

            assert_eq!(layout, 1, "{table}: the value of {akey:x}");
        }
    }
}

/// Checks that a copy of the file `name`, which `open` opens, keeps its format whatever is written there.
#[track_caller]
fn assert_writes_keep_the_format(name: &str, open: fn(&Path) -> ArborDb) {
    // With an index, each write reaches the engine at once.
    // Without any, a transaction holds the directories that it changes, and the files that it edits, until it commits.
    for is_indexed in [true, false] {
        let (_dir, path) = copy_of(name);

        if !is_indexed {
            let table = open(&path).open_table("t").unwrap();
            assert!(table.delete_index("by_age").unwrap());
        }

        write_everywhere(&open(&path));
        assert_of_the_first_format(&path);
    }
}

#[test]
fn a_database_of_1_0_0_opens_as_it_is_and_keeps_its_format() {
    let open = |path: &Path| ArborDb::open(path).unwrap();

    let (_dir, path) = copy_of("1.0.0.arbordb");
    assert_of_the_first_format(&path);

    assert_as_written(&open(&path));
    assert_of_the_first_format(&path);
    assert_writes_keep_the_format("1.0.0.arbordb", open);
}

#[test]
fn a_database_of_1_0_0_holds_links_in_its_format() {
    let ann = user("Ann", 41, &["admin", "staff"]);
    let (_dir, path) = copy_of("1.0.0.arbordb");

    {
        let db = ArborDb::open(&path).unwrap();
        let [t, other] = ["t", "other"].map(|name| db.open_table(name).unwrap());

        let r = t.read().unwrap();
        let link: FKey = r.link("users/ann").unwrap().unwrap();
        assert_eq!(r.follow(&link).unwrap(), ann);
        drop(r);

        let w = other.write().unwrap();
        w.store("notes/about", &link).unwrap();
        assert_eq!(w.follow(&link).unwrap(), ann);
        w.commit().unwrap();

        let w = t.write().unwrap();
        w.mv("users/ann", "a/b/ann").unwrap();
        w.commit().unwrap();
    }
    assert_of_the_first_format(&path);

    let db = ArborDb::open(&path).unwrap();
    db.rename_table("t", "people").unwrap();

    let r = db.open_table("other").unwrap().read().unwrap();
    let link: FKey = r.load("notes/about").unwrap().unwrap();
    assert_eq!(r.follow(&link).unwrap(), ann);
}

#[test]
fn a_database_of_1_0_0_holds_the_scalars_of_the_standard_library_in_its_format() {
    let (_dir, path) = copy_of("1.0.0.arbordb");
    let session = || (SocketAddr::from(([127, 0, 0, 1], 80)), Duration::MAX);

    {
        let w = ArborDb::open(&path).unwrap().open_table("t").unwrap().write().unwrap();
        w.store("a/b/session", &session()).unwrap();
        w.commit().unwrap();
    }
    assert_of_the_first_format(&path);

    let db = ArborDb::open(&path).unwrap();
    let r = db.open_table("t").unwrap().read().unwrap();
    assert_eq!(r.load("a/b/session").unwrap(), Some(session()));
}

#[test]
fn a_read_by_a_key_or_by_a_link_goes_over_the_table_once() {
    let (_dir, path) = copy_of("1.0.0.arbordb");
    let table = ArborDb::open(&path).unwrap().open_table("other").unwrap();

    // A pass keeps the key of each directory: those of 500 take more room than whatever else a read asks for.
    let w = table.write().unwrap();
    for n in 0..250 {
        w.store_value(format!("users/{n}/profile/age"), &number(n)).unwrap();
    }
    w.commit().unwrap();

    // Through a view, each read needs the directories that lead to its a-node.
    let r = table.read().unwrap();
    let keys = ["users/125/profile", "users/125/profile/age"].map(|path| r.key_of(path).unwrap().unwrap());
    let links = keys.map(|key| -> FKey { key.to_string().replace("key:", "fkey:other:").parse().unwrap() });
    let view = r.rooted("users").unwrap();

    let mut pass = None;
    for [dir, file] in [keys.map(Location::from), links.map(Location::from)] {
        assert_each_goes_over_the_table_once(&view, &dir, &file, &mut pass);
    }
}

/// Asserts that each read of `view` at `dir`, a directory of one child, or at `file`, that child, of the value 125,
/// asks for as many bytes as one pass over the table does: `pass`, which the first read tells.
fn assert_each_goes_over_the_table_once(
    view: &RootedRead<'_>,
    dir: &Location,
    file: &Location,
    pass: &mut Option<usize>,
) {
    let reads: &[(&str, &dyn Fn())] = &[
        ("path_of", &|| assert!(view.path_of(file).unwrap().is_some())),
        ("load", &|| assert_eq!(view.load::<i64>(file).unwrap(), Some(125))),
        ("load_value", &|| {
            assert_eq!(view.load_value(file).unwrap(), Some(number(125)))
        }),
        #[cfg(feature = "serde")]
        ("load_serde_value", &|| {
            assert_eq!(view.load_serde_value::<i64>(file).unwrap(), Some(125))
        }),
        ("fetch", &|| {
            assert!(view.fetch::<Leaf<'static, i64>>(file).unwrap().is_some())
        }),
        ("get", &|| {
            assert_eq!(view.get(file, "").unwrap(), Some(Scalar::I64(125)))
        }),
        ("kind", &|| assert_eq!(view.kind(file).unwrap(), Some(EntryKind::File))),
        ("exists", &|| assert!(view.exists(file).unwrap())),
        ("link", &|| assert!(view.link::<i64>(file).unwrap().is_some())),
        ("ls", &|| assert_eq!(view.ls(dir).unwrap().len(), 1)),
        ("export_to_json", &|| {
            assert_eq!(view.export_to_json(file, None).unwrap(), "125")
        }),
        ("export_to_yaml", &|| {
            assert_eq!(view.export_to_yaml(file).unwrap(), "125\n")
        }),
        #[cfg(feature = "entry-timestamps")]
        ("times", &|| assert!(view.times(file).unwrap().is_some())),
        #[cfg(feature = "permissions")]
        ("get_acl", &|| {
            assert_eq!(view.get_acl(file, AclClass::Other).unwrap(), Rights::None)
        }),
        #[cfg(feature = "permissions")]
        ("owner", &|| assert_eq!(view.owner(file).unwrap(), None)),
        #[cfg(feature = "permissions")]
        ("groups", &|| assert!(view.groups(file).unwrap().is_empty())),
    ];

    for (read, run) in reads {
        // The first time, a read fills the caches as well.
        run();

        let bytes = asked(run);
        let pass = *pass.get_or_insert(bytes);
        assert!(
            bytes.abs_diff(pass) < pass / 2,
            "{read} at {file}: {bytes} bytes, where one pass over the table asks for {pass}"
        );
    }
}

#[cfg(feature = "permissions")]
#[test]
fn a_protected_database_of_1_0_0_does_so_under_its_seals() {
    use std::assert_matches;

    use arbordb::AdbError;

    let open = |path: &Path| ArborDb::open_with_authentication(path, "master", "master-pw").unwrap();

    let (_dir, path) = copy_of("1.0.0-protected.arbordb");
    assert_of_the_first_format(&path);

    // What reads a value verifies its seal, and that of each directory on the way to it.
    let master = open(&path);
    assert_as_written(&master);

    {
        let r = master.open_table("t").unwrap().read().unwrap();
        let [ann, bob, deep] = ["users/ann", "users/bob", "a/b/c/deep"].map(|path| r.key_of(path).unwrap().unwrap());
        let [to_ann, to_bob, to_deep] = [ann, bob, deep].map(|key| -> FKey { r.link(key).unwrap().unwrap() });

        let alice = master.with_authentication("alice", "alice-pw").unwrap();
        let r = alice.open_table("t").unwrap().read().unwrap();

        let value = Some(user("Ann", 41, &["admin", "staff"]));
        assert_eq!(r.load_value("users/ann").unwrap(), value);
        assert_eq!(r.load_value(ann).unwrap(), value);
        assert_eq!(r.path_of(ann).unwrap(), Some(APath::parse("users/ann").unwrap()));

        for (path, key) in [("users/bob", bob), ("a/b/c/deep", deep)] {
            assert_matches!(r.load_value(path), Err(AdbError::PermissionDenied(_)));
            assert_matches!(r.load_value(key), Err(AdbError::PermissionDenied(_)));
            assert_matches!(r.path_of(key), Err(AdbError::PermissionDenied(_)));
        }

        // So it is with the links to them, whichever table they are followed from.
        for table in ["t", "other"] {
            let r = alice.open_table(table).unwrap().read().unwrap();
            assert_eq!(Some(r.follow(&to_ann).unwrap()), value);
            assert_eq!(r.load_value(&to_ann).unwrap(), value);
            for link in [&to_bob, &to_deep] {
                assert_matches!(r.follow(link), Err(AdbError::PermissionDenied(_)));
                assert_matches!(r.load_value(link), Err(AdbError::PermissionDenied(_)));
            }
        }
    }

    assert_of_the_first_format(&path);
    assert_writes_keep_the_format("1.0.0-protected.arbordb", open);
}
