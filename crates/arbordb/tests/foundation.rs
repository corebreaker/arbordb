//! Foundation storage tests: the virtual-filesystem API and value round-trips.

use arbordb::{
    data::Scalar,
    entry::{Entry, EntryKind},
    AdbError,
    ArborDb,
    Value,
};

use std::{assert_matches, collections::BTreeMap};

/// A small `{ name, age }` document.
fn user(name: &str, age: u32) -> Value {
    let mut fields = BTreeMap::new();
    fields.insert(String::from("name"), Value::Leaf(Scalar::Str(name.to_string())));
    fields.insert(String::from("age"), Value::Leaf(Scalar::U32(age)));

    Value::Node(fields)
}

#[test]
fn stores_and_loads_a_value() {
    let db = ArborDb::create_in_memory().unwrap();
    let table = db.open_table("t").unwrap();

    let w = table.write().unwrap();
    w.store_value("users/alice", &user("Alice", 30)).unwrap();
    w.commit().unwrap();

    let r = table.read().unwrap();
    assert_eq!(r.load_value("users/alice").unwrap(), Some(user("Alice", 30)));
    assert_eq!(
        r.get("users/alice", "name").unwrap(),
        Some(Scalar::Str(String::from("Alice")))
    );
    assert_eq!(r.get_as::<u32>("users/alice", "age").unwrap(), Some(30));
    assert_eq!(r.load_value("users/bob").unwrap(), None);
}

#[test]
fn reports_kinds_and_lists_a_directory() {
    let db = ArborDb::create_in_memory().unwrap();
    let table = db.open_table("t").unwrap();

    let w = table.write().unwrap();
    w.store_value("users/alice", &user("Alice", 30)).unwrap();
    w.store_value("users/bob", &user("Bob", 40)).unwrap();
    w.mkdir("users/teams").unwrap();
    w.commit().unwrap();

    let r = table.read().unwrap();
    assert_eq!(r.kind("users").unwrap(), Some(EntryKind::Dir));
    assert_eq!(r.kind("users/alice").unwrap(), Some(EntryKind::File));
    assert_eq!(r.kind("users/teams").unwrap(), Some(EntryKind::Dir));
    assert_eq!(r.kind("missing").unwrap(), None);

    // `ls` comes back in name order, each child with the key that its path leads to.
    let child = |name: &str, kind| {
        let key = r.key_of(format!("users/{name}")).unwrap().unwrap();

        Entry::new(name.to_string(), kind, key)
    };

    assert_eq!(
        r.ls("users").unwrap(),
        [
            child("alice", EntryKind::File),
            child("bob", EntryKind::File),
            child("teams", EntryKind::Dir),
        ]
    );
}

#[test]
fn navigates_nested_values_by_vpath() {
    let db = ArborDb::create_in_memory().unwrap();
    let table = db.open_table("t").unwrap();

    let mut address = BTreeMap::new();
    address.insert(String::from("city"), Value::Leaf(Scalar::Str(String::from("Paris"))));

    let mut doc = BTreeMap::new();
    doc.insert(String::from("address"), Value::Node(address));
    doc.insert(
        String::from("scores"),
        Value::List(vec![Value::Leaf(Scalar::I64(10)), Value::Leaf(Scalar::I64(20))]),
    );

    let w = table.write().unwrap();
    w.store_value("p", &Value::Node(doc)).unwrap();
    w.commit().unwrap();

    let r = table.read().unwrap();
    assert_eq!(
        r.get("p", "address/city").unwrap(),
        Some(Scalar::Str(String::from("Paris")))
    );
    assert_eq!(r.get_as::<i64>("p", "scores[1]").unwrap(), Some(20));
    assert_eq!(r.get("p", "scores[5]").unwrap(), None); // out of range
    assert_eq!(r.get("p", "address").unwrap(), None); // not a scalar leaf
}

#[test]
fn accepts_prebuilt_arbor_and_value_paths() {
    use arbordb::path::{APath, VPath};

    let db = ArborDb::create_in_memory().unwrap();
    let table = db.open_table("t").unwrap();

    // A pre-built `APath` is accepted anywhere a `&str` access path is (`IntoArborPath`).
    let alice = APath::parse("users/alice").unwrap();

    let w = table.write().unwrap();
    w.store_value(&alice, &user("Alice", 30)).unwrap();
    w.commit().unwrap();

    let r = table.read().unwrap();
    assert_eq!(r.load_value(&alice).unwrap(), Some(user("Alice", 30)));

    // A `VPath` assembled with the `/` operator is accepted for the intra-value
    // position (`IntoValuePath`) — equivalent to the string a caller would pass.
    let at = VPath::root() / "age";
    assert_eq!(r.get_as::<u32>(alice, at).unwrap(), Some(30));
}

#[test]
fn an_access_path_may_start_with_a_slash_which_changes_nothing() {
    let db = ArborDb::create_in_memory().unwrap();
    let table = db.open_table("t").unwrap();

    let w = table.write().unwrap();
    w.store_value("/users/alice", &user("Alice", 30)).unwrap();
    w.cp("/users/alice", "users/bob").unwrap();
    w.mv("users/bob", "/users/carol").unwrap();
    w.mkdir("/teams").unwrap();
    assert!(w.rm("/teams").unwrap());

    // Alone, it is the root, where no value is ever stored.
    assert_matches!(w.store_value("/", &user("Root", 0)), Err(AdbError::CannotAccess(_)));
    w.commit().unwrap();

    let r = table.read().unwrap();
    let users = r.key_of("/users").unwrap().unwrap();
    assert_eq!(
        r.ls("/").unwrap(),
        [Entry::new(String::from("users"), EntryKind::Dir, users)]
    );

    for name in ["alice", "carol"] {
        for path in [format!("users/{name}"), format!("/users/{name}")] {
            assert_eq!(r.load_value(&path).unwrap(), Some(user("Alice", 30)), "{path}");
            assert_eq!(r.get_as::<u32>(&path, "age").unwrap(), Some(30), "{path}");
        }
    }

    // The path of a scalar in a value starts with none: that of a file, given in its place, is refused for it.
    assert_matches!(
        r.get("/users/alice", "/users/alice"),
        Err(AdbError::InvalidPath(told)) if told == "'/users/alice' starts with a '/', which only an access path may do"
    );
}

#[test]
fn a_text_that_is_no_path_is_refused_where_one_that_leads_nowhere_answers_nothing() {
    let db = ArborDb::create_in_memory().unwrap();
    let table = db.open_table("t").unwrap();

    let w = table.write().unwrap();
    w.store_value("users/alice", &user("Alice", 30)).unwrap();

    // The path of the file, then that of the scalar in its value, even where no file is there.
    assert_eq!(w.get("users/bob", "age").unwrap(), None);
    assert_eq!(w.get("users/alice", "size").unwrap(), None);
    assert_matches!(w.get("users//alice", "age"), Err(AdbError::InvalidPath(_)));
    assert_matches!(w.get("users/alice", "age[x]"), Err(AdbError::InvalidPath(_)));
    assert_matches!(w.get("users/bob", "age[x]"), Err(AdbError::InvalidPath(_)));
    w.commit().unwrap();

    let r = table.read().unwrap();
    assert_matches!(r.get("users//alice", "age"), Err(AdbError::InvalidPath(_)));
    assert_matches!(r.get("users/alice", "age[x]"), Err(AdbError::InvalidPath(_)));
    assert_matches!(r.get_as::<u32>("users/bob", "age[x]"), Err(AdbError::InvalidPath(_)));

    // A view takes either as its transaction does.
    let users = r.rooted("users").unwrap();
    assert_eq!(users.get("bob", "age").unwrap(), None);
    assert_matches!(users.get("no//one", "age"), Err(AdbError::InvalidPath(_)));
}

#[test]
fn overwrites_a_file_then_removes_it() {
    let db = ArborDb::create_in_memory().unwrap();
    let table = db.open_table("t").unwrap();

    {
        let w = table.write().unwrap();
        w.store_value("a/x", &user("X", 1)).unwrap();
        w.commit().unwrap();
    }
    {
        let w = table.write().unwrap();
        w.store_value("a/x", &user("X", 2)).unwrap();
        w.commit().unwrap();
    }

    {
        let r = table.read().unwrap();
        assert_eq!(r.get_as::<u32>("a/x", "age").unwrap(), Some(2));
    }

    {
        let w = table.write().unwrap();
        assert!(w.rm("a/x").unwrap());
        assert!(!w.rm("a/x").unwrap()); // already gone
        w.commit().unwrap();
    }

    let r = table.read().unwrap();
    assert_eq!(r.load_value("a/x").unwrap(), None);
    assert!(r.exists("a").unwrap()); // the parent directory survives
}

#[test]
fn removing_a_directory_cascades() {
    let db = ArborDb::create_in_memory().unwrap();
    let table = db.open_table("t").unwrap();

    let w = table.write().unwrap();
    w.store_value("org/team/alice", &user("Alice", 30)).unwrap();
    w.store_value("org/team/bob", &user("Bob", 40)).unwrap();
    w.commit().unwrap();

    let w = table.write().unwrap();
    assert!(w.rm("org/team").unwrap());
    w.commit().unwrap();

    let r = table.read().unwrap();
    assert_eq!(r.load_value("org/team/alice").unwrap(), None);
    assert!(!r.exists("org/team").unwrap());
    assert!(r.exists("org").unwrap());
}

#[test]
fn persists_across_reopen() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("test.arbordb");

    {
        let db = ArborDb::create(&path).unwrap();
        let table = db.open_table("t").unwrap();
        let w = table.write().unwrap();
        w.store_value("users/alice", &user("Alice", 30)).unwrap();
        w.commit().unwrap();
    }

    {
        let db = ArborDb::open(&path).unwrap();
        let table = db.open_table("t").unwrap();
        let r = table.read().unwrap();
        assert_eq!(r.load_value("users/alice").unwrap(), Some(user("Alice", 30)));
    }
}

#[test]
fn rejects_reserved_and_empty_table_names() {
    let db = ArborDb::create_in_memory().unwrap();

    assert!(db.open_table("").is_err());
    assert!(db.open_table("$metadata").is_err());
    assert!(db.open_table("ok").is_ok());
}

#[test]
fn moves_a_node_and_rejects_bad_targets() {
    let db = ArborDb::create_in_memory().unwrap();
    let table = db.open_table("t").unwrap();

    let w = table.write().unwrap();
    w.store_value("a/x", &user("X", 7)).unwrap();
    w.store_value("d/f", &user("F", 1)).unwrap();
    w.commit().unwrap();

    let w = table.write().unwrap();
    w.mv("a/x", "b/y").unwrap();
    // A move into a descendant is refused, and changes nothing.
    assert!(w.mv("d", "d/child").is_err());
    w.commit().unwrap();

    let r = table.read().unwrap();
    assert_eq!(r.load_value("b/y").unwrap(), Some(user("X", 7)));
    assert_eq!(r.load_value("a/x").unwrap(), None);
    assert!(r.exists("d/f").unwrap());
}

#[test]
fn moves_and_copies_onto_an_ancestor_are_refused_and_change_nothing() {
    let names = |entries: Vec<Entry>| entries.iter().map(|entry| entry.name().to_string()).collect::<Vec<_>>();

    let db = ArborDb::create_in_memory().unwrap();
    let table = db.open_table("t").unwrap();

    let w = table.write().unwrap();
    w.store_value("a/b/c/d", &user("D", 4)).unwrap();
    w.store_value("a/x", &user("X", 7)).unwrap();
    w.commit().unwrap();

    // Replacing an ancestor of the source would delete the source with it: the parent and a further ancestor
    // are both refused, by a move and by a copy alike.
    let w = table.write().unwrap();
    for (src, dst) in [("a/b", "a"), ("a/b/c", "a"), ("a/b/c/d", "a/b")] {
        assert_matches!(
            w.mv(src, dst),
            Err(AdbError::CannotAccess(message)) if message == "cannot move an a-node onto one of its ancestors"
        );
        assert_matches!(
            w.cp(src, dst),
            Err(AdbError::CannotAccess(message)) if message == "cannot copy an a-node onto one of its ancestors"
        );
    }

    // Each refusal left the tree as it was, before and after a commit.
    assert_eq!(names(w.ls("").unwrap()), ["a"]);
    assert_eq!(names(w.ls("a").unwrap()), ["b", "x"]);
    assert_eq!(w.load_value("a/b/c/d").unwrap(), Some(user("D", 4)));
    assert_eq!(w.load_value("a/x").unwrap(), Some(user("X", 7)));
    w.commit().unwrap();

    let r = table.read().unwrap();
    assert_eq!(names(r.ls("").unwrap()), ["a"]);
    assert_eq!(names(r.ls("a").unwrap()), ["b", "x"]);
    assert_eq!(r.load_value("a/b/c/d").unwrap(), Some(user("D", 4)));
    assert_eq!(r.load_value("a/x").unwrap(), Some(user("X", 7)));
}

#[test]
fn copies_a_subtree_independently() {
    let db = ArborDb::create_in_memory().unwrap();
    let table = db.open_table("t").unwrap();

    let w = table.write().unwrap();
    w.store_value("org/team/alice", &user("Alice", 30)).unwrap();
    w.store_value("org/team/bob", &user("Bob", 40)).unwrap();
    w.commit().unwrap();

    let w = table.write().unwrap();
    w.cp("org", "backup").unwrap();
    w.commit().unwrap();

    let r = table.read().unwrap();
    assert_eq!(r.load_value("backup/team/alice").unwrap(), Some(user("Alice", 30)));
    assert_eq!(r.load_value("org/team/alice").unwrap(), Some(user("Alice", 30)));

    // The copy is independent: overwriting the original leaves the copy untouched.
    let w = table.write().unwrap();
    w.store_value("org/team/alice", &user("Alice", 99)).unwrap();
    w.commit().unwrap();

    let r = table.read().unwrap();
    assert_eq!(r.get_as::<u32>("org/team/alice", "age").unwrap(), Some(99));
    assert_eq!(r.get_as::<u32>("backup/team/alice", "age").unwrap(), Some(30));
}

#[test]
fn reads_stay_coherent_across_commits() {
    let db = ArborDb::create_in_memory().unwrap();
    let table = db.open_table("t").unwrap();

    {
        let w = table.write().unwrap();
        w.store_value("x", &user("X", 1)).unwrap();
        w.commit().unwrap();
    }

    // Populate the caches at the first generation.
    {
        let r = table.read().unwrap();
        assert_eq!(r.get_as::<u32>("x", "age").unwrap(), Some(1));
    }

    {
        let w = table.write().unwrap();
        w.store_value("x", &user("X", 2)).unwrap();
        w.commit().unwrap();
    }

    // A newer snapshot must see the new value, never a stale cached one.
    {
        let r = table.read().unwrap();
        assert_eq!(r.get_as::<u32>("x", "age").unwrap(), Some(2));
    }
}

#[test]
fn a_fresh_database_is_neither_protected_nor_read_only() {
    let db = ArborDb::create_in_memory().unwrap();

    assert!(!db.is_protected().unwrap());
    assert!(!db.is_readonly());
}
