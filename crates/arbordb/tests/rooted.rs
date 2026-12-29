//! Rooted transaction views: paths relative to a fixed root, and root-scoped queries.

use std::collections::BTreeMap;

use arbordb::{
    data::Scalar,
    index::{IndexColumn, IndexDef},
    path::{APath, VPath},
    txn::IndexQuery,
    ArborDb,
    Value,
};

fn user(age: i64) -> Value {
    Value::Node(BTreeMap::from([(String::from("age"), Value::Leaf(Scalar::I64(age)))]))
}

#[test]
fn rooted_read_and_write_forward_relative_paths() {
    let db = ArborDb::create_in_memory().unwrap();
    let table = db.open_table("t").unwrap();

    {
        let w = table.write().unwrap();
        let users = w.rooted("users").unwrap();

        users.store_value("alice", &user(30)).unwrap();
        users.store_value("bob", &user(40)).unwrap();
        users.mv("bob", "carol").unwrap(); // users/bob -> users/carol

        w.commit().unwrap();
    }

    let r = table.read().unwrap();
    let users = r.rooted("users").unwrap();

    assert_eq!(users.root().to_string(), "users");
    assert_eq!(users.get_as::<i64>("alice", "age").unwrap(), Some(30));
    assert!(!users.exists("bob").unwrap());
    assert!(users.exists("carol").unwrap());

    // `ls("")` lists the view's own root, in name order.
    let names: Vec<String> = users
        .ls("")
        .unwrap()
        .into_iter()
        .map(|entry| entry.name().to_string())
        .collect();

    assert_eq!(names, ["alice", "carol"]);

    // A nested view descends further; the empty path addresses the nested root itself.
    assert_eq!(
        users.rooted("alice").unwrap().get_as::<i64>("", "age").unwrap(),
        Some(30)
    );

    // The absolute transaction confirms the joined paths.
    assert_eq!(r.get_as::<i64>("users/carol", "age").unwrap(), Some(40));
}

#[test]
fn a_path_that_starts_with_a_slash_starts_from_the_root_of_the_view() {
    let db = ArborDb::create_in_memory().unwrap();
    let table = db.open_table("t").unwrap();

    let w = table.write().unwrap();
    w.store_value("alice", &user(10)).unwrap();
    w.rooted("/users").unwrap().store_value("/alice", &user(30)).unwrap();
    w.commit().unwrap();

    let r = table.read().unwrap();
    let users = r.rooted("/users").unwrap();
    assert_eq!(users.root().to_string(), "users");

    // The table has an `alice` at its root too, which no path given to the view reaches.
    assert_eq!(users.get_as::<i64>("/alice", "age").unwrap(), Some(30));
    assert_eq!(users.load_value("/users/alice").unwrap(), None);
    assert_eq!(users.rooted("/alice").unwrap().root().to_string(), "users/alice");
}

#[test]
fn rooted_write_forwards_every_operation() {
    use arbordb::{
        data::{Leaf, LeafMut},
        entry::EntryKind,
        export::{JsonExporter, YamlExporter},
    };

    let db = ArborDb::create_in_memory().unwrap();
    let table = db.open_table("t").unwrap();

    {
        let w = table.write().unwrap();
        let root = w.rooted("data").unwrap();
        assert_eq!(root.root().to_string(), "data");

        // A nested view is rooted relative to this one.
        let nested = root.rooted("inner").unwrap();
        assert_eq!(nested.root().to_string(), "data/inner");

        root.store("n", &5i64).unwrap();
        root.store_value("v", &user(30)).unwrap();
        root.mkdir("dir").unwrap();

        assert!(root.exists("dir").unwrap());
        assert_eq!(root.kind("dir").unwrap(), Some(EntryKind::Dir));
        assert_eq!(root.kind("n").unwrap(), Some(EntryKind::File));

        {
            let leaf: LeafMut<'_, i64> = root.fetch_mut("n").unwrap().unwrap();
            leaf.set(&6).unwrap();
        }

        assert_eq!(root.load::<i64>("n").unwrap(), Some(6));
        assert_eq!(root.load_value("v").unwrap(), Some(user(30)));
        assert_eq!(root.get_as::<i64>("v", "age").unwrap(), Some(30));
        assert!(root.get("v", "age").unwrap().is_some());

        {
            let leaf: Leaf<'static, i64> = root.fetch("n").unwrap().unwrap();
            assert_eq!(leaf.get().unwrap(), 6);
        }

        let names: Vec<String> = root.ls("").unwrap().into_iter().map(|e| e.name().to_string()).collect();
        assert!(names.contains(&String::from("n")));

        root.cp("v", "v2").unwrap();
        assert!(root.exists("v2").unwrap());
        root.mv("v2", "v3").unwrap();
        assert!(!root.exists("v2").unwrap());
        assert!(root.exists("v3").unwrap());
        assert!(root.rm("v3").unwrap());
        assert!(!root.rm("v3").unwrap());

        assert!(root.export_to_json("v", None).unwrap().contains("age"));
        assert!(root.export_to_yaml("v").unwrap().contains("age"));

        w.commit().unwrap();
    }

    // The read view forwards the same relative paths.
    let r = table.read().unwrap();
    let root = r.rooted("data").unwrap();

    assert_eq!(root.load::<i64>("n").unwrap(), Some(6));
    assert_eq!(root.load_value("v").unwrap(), Some(user(30)));
    assert_eq!(root.kind("v").unwrap(), Some(EntryKind::File));
    assert!(root.get("v", "age").unwrap().is_some());

    {
        let leaf: Leaf<'static, i64> = root.fetch("n").unwrap().unwrap();
        assert_eq!(leaf.get().unwrap(), 6);
    }

    assert!(root.export_to_json("v", None).unwrap().contains("age"));
    assert!(root.export_to_yaml("v").unwrap().contains("age"));
}

/// The names a write view lists at its own root.
fn names_at_root(view: &arbordb::txn::RootedWrite) -> Vec<String> {
    view.ls("")
        .unwrap()
        .into_iter()
        .map(|entry| entry.name().to_string())
        .collect()
}

/// Asserts that `result` is a `CannotAccess` refusal carrying `message`.
fn assert_refused<T: std::fmt::Debug>(result: arbordb::AdbResult<T>, message: &str) {
    match result {
        Err(arbordb::AdbError::CannotAccess(refusal)) => assert_eq!(refusal, message),
        other => panic!("expected the refusal {message:?}, got {other:?}"),
    }
}

#[test]
fn rooted_write_refuses_its_own_root() {
    let db = ArborDb::create_in_memory().unwrap();
    let table = db.open_table("t").unwrap();
    let w = table.write().unwrap();

    w.store_value("v/x", &user(1)).unwrap();
    w.store_value("v/d/y", &user(2)).unwrap();

    let view = w.rooted("v").unwrap();
    let nested = view.rooted("d").unwrap();

    for root in [&view, &nested] {
        assert_refused(root.store("", &1i64), "cannot store a file at the root");
        assert_refused(root.store_value("", &user(3)), "cannot store a file at the root");
        assert_refused(root.rm(""), "cannot remove the root");
        assert_refused(root.mv("", "z"), "cannot move the root");
        assert_refused(root.mv("", ""), "cannot move the root");
        assert_refused(root.cp("", "z"), "cannot copy the root");
        assert_refused(root.cp("", ""), "cannot copy the root");
    }

    assert_refused(view.mv("x", ""), "cannot move onto the root");
    assert_refused(view.cp("x", ""), "cannot copy onto the root");
    assert_refused(nested.mv("y", ""), "cannot move onto the root");
    assert_refused(nested.cp("y", ""), "cannot copy onto the root");

    // Both views, and the subtree under them, are left as they were.
    assert_eq!(names_at_root(&view), ["d", "x"]);
    assert_eq!(names_at_root(&nested), ["y"]);
    assert_eq!(view.get_as::<i64>("x", "age").unwrap(), Some(1));
    assert_eq!(nested.get_as::<i64>("y", "age").unwrap(), Some(2));
    assert!(!view.exists("z").unwrap());
    assert!(!nested.exists("z").unwrap());

    // Below its root, a view still writes, removes and relinks.
    view.mv("x", "d/x").unwrap();
    nested.cp("x", "w").unwrap();
    assert!(nested.rm("y").unwrap());
    assert_eq!(names_at_root(&nested), ["w", "x"]);
}

#[cfg(feature = "serde")]
#[test]
fn rooted_views_forward_serde_values() {
    let db = ArborDb::create_in_memory().unwrap();
    let table = db.open_table("t").unwrap();

    {
        let w = table.write().unwrap();
        let root = w.rooted("data").unwrap();
        root.store_serde_value("s", &7i64).unwrap();
        assert_eq!(root.load_serde_value::<i64>("s").unwrap(), Some(7));

        match root.store_serde_value("", &8i64) {
            Err(arbordb::AdbError::CannotAccess(refusal)) => assert_eq!(refusal, "cannot store a file at the root"),
            other => panic!("expected the view's root refused, got {other:?}"),
        }

        assert_eq!(root.load_serde_value::<i64>("s").unwrap(), Some(7));
        w.commit().unwrap();
    }

    let r = table.read().unwrap();
    let root = r.rooted("data").unwrap();
    assert_eq!(root.load_serde_value::<i64>("s").unwrap(), Some(7));
}

#[test]
fn a_query_keeps_to_its_view_whatever_the_scope_that_it_is_given() {
    let db = ArborDb::create_in_memory().unwrap();
    let table = db.open_table("t").unwrap();

    let columns = vec![IndexColumn::asc(VPath::root().child_name("age"))];
    let by_age = IndexDef::new(String::from("by_age"), String::from("*/*/*"), columns, false);
    table.create_index(&by_age).unwrap();

    let w = table.write().unwrap();
    for (path, age) in [("a/a/x", 1), ("a/b/x", 2), ("b/a/x", 3)] {
        w.store_value(path, &user(age)).unwrap();
    }
    w.commit().unwrap();

    let ages = |query: IndexQuery<'_>| {
        let found = query.run::<BTreeMap<String, i64>>().unwrap();

        found.iter().map(|user| user["age"]).collect::<Vec<_>>()
    };

    // The scopes given to a query in the view of `a`, one after the other, then the ages that it finds there.
    let cases: [(&[&str], &[i64]); 6] = [
        (&[], &[1, 2]),
        // Each is relative to the root of the view, as any path given to it is, so that none leads out of it.
        (&["a"], &[1]),
        (&["b/x"], &[2]),
        (&["b/a"], &[]),
        // The last one stands alone.
        (&["a", "b"], &[2]),
        (&["c", "a"], &[1]),
    ];

    let (r, w) = (table.read().unwrap(), table.write().unwrap());
    let (of_reader, of_writer) = (r.rooted("a").unwrap(), w.rooted("a").unwrap());

    for (scopes, expected) in cases {
        for query in [of_reader.query("by_age"), of_writer.query("by_age")] {
            let scoped = scopes
                .iter()
                .fold(query, |query, scope| query.under(APath::parse(scope).unwrap()));

            assert_eq!(ages(scoped), expected, "{scopes:?}");
        }
    }

    // Out of a view, a scope is a path of the table.
    assert_eq!(ages(r.query("by_age").under(APath::parse("b/a").unwrap())), [3]);
    assert_eq!(ages(w.query("by_age").under(APath::parse("a").unwrap())), [1, 2]);
}

#[cfg(feature = "derive")]
mod scoped {
    use arbordb::{AData, ArborDb};

    #[derive(AData, Debug, Clone, PartialEq)]
    #[arbor(index(name = "by_age", columns(age)))]
    struct Profile {
        age: i64,
    }

    #[test]
    fn rooted_query_keeps_only_entities_under_the_root() {
        let db = ArborDb::create_in_memory().unwrap();
        let table = db.open_table("t").unwrap();

        // Each person owns one `profile` entity.
        table.create_indexes::<Profile>("*/profile").unwrap();

        {
            let w = table.write().unwrap();
            w.store::<Profile>(
                "alice/profile",
                &Profile {
                    age: 30,
                },
            )
            .unwrap();
            w.store::<Profile>(
                "bob/profile",
                &Profile {
                    age: 40,
                },
            )
            .unwrap();
            w.commit().unwrap();
        }

        let r = table.read().unwrap();

        // The table-global query sees both profiles.
        assert_eq!(r.find::<Profile>("by_age", &[]).unwrap().len(), 2);

        // A view rooted at `alice` keeps only the profile under it.
        let alice = r.rooted("alice").unwrap();
        assert_eq!(
            alice.find::<Profile>("by_age", &[]).unwrap(),
            vec![Profile {
                age: 30,
            }]
        );
    }

    #[test]
    fn rooted_write_view_queries_under_its_root() {
        let db = ArborDb::create_in_memory().unwrap();
        let table = db.open_table("t").unwrap();

        table.create_indexes::<Profile>("*/profile").unwrap();

        {
            let w = table.write().unwrap();
            w.store::<Profile>(
                "alice/profile",
                &Profile {
                    age: 30,
                },
            )
            .unwrap();
            w.store::<Profile>(
                "bob/profile",
                &Profile {
                    age: 40,
                },
            )
            .unwrap();

            // A write view rooted at `alice` sees only the profile under it, reading the
            // transaction's own uncommitted index state.
            let alice = w.rooted("alice").unwrap();
            assert_eq!(
                alice.find::<Profile>("by_age", &[]).unwrap(),
                vec![Profile {
                    age: 30,
                }]
            );
            assert_eq!(alice.query("by_age").run::<Profile>().unwrap().len(), 1);

            w.commit().unwrap();
        }
    }
}
