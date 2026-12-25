//! Reading through a write transaction.
//!
//! A [`WriteTxn`](arbordb::txn::WriteTxn) exposes the same reads as a [`ReadTxn`](arbordb::txn::ReadTxn),
//! but over its **own uncommitted state** — so a read-modify-write stays atomic within one transaction,
//! with no window for a concurrent commit to slip between a separate read and the write.
//!
//! Each of those reads borrows the entries it walks in place, for its own span alone, as a cold read does:
//! it returns what a reader returns, interleaves freely with the transaction's writes,
//! and sees the entries the transaction holds in its write-back cache.

use arbordb::{
    data::{Leaf, LeafMut, MapMut, Scalar, Seq, SeqMut},
    entry::{Entry, EntryKind},
    export::JsonExporter,
    path::VPath,
    AdbError,
    ArborDb,
    Table,
    Value,
};

use std::{assert_matches, collections::BTreeMap};

fn user(age: i64) -> Value {
    Value::Node(BTreeMap::from([(String::from("age"), Value::Leaf(Scalar::I64(age)))]))
}

/// A file holding `id` and a list `xs` of the integers `0..len`.
fn numbers(id: i64, len: i64) -> Value {
    Value::Node(BTreeMap::from([
        (String::from("id"), Value::Leaf(Scalar::I64(id))),
        (
            String::from("xs"),
            Value::List((0..len).map(|x| Value::Leaf(Scalar::I64(x))).collect()),
        ),
    ]))
}

/// The `(name, kind)` pairs of a directory listing.
fn listed(entries: Vec<Entry>) -> Vec<(String, EntryKind)> {
    entries
        .into_iter()
        .map(|entry| (entry.name().to_string(), entry.kind()))
        .collect()
}

#[test]
fn a_writer_reads_its_own_uncommitted_state() {
    let db = ArborDb::create_in_memory().unwrap();
    let table = db.open_table("t").unwrap();

    let w = table.write().unwrap();
    w.store_value("users/alice", &user(30)).unwrap();

    // Every read surface reflects the pending write, before any commit.
    assert!(w.exists("users/alice").unwrap());
    assert_eq!(w.kind("users/alice").unwrap(), Some(EntryKind::File));
    assert_eq!(w.get_as::<i64>("users/alice", "age").unwrap(), Some(30));
    assert_eq!(w.load_value("users/alice").unwrap(), Some(user(30)));

    let names: Vec<String> = w
        .ls("users")
        .unwrap()
        .into_iter()
        .map(|e| e.name().to_string())
        .collect();
    assert_eq!(names, vec![String::from("alice")]);

    w.commit().unwrap();

    let r = table.read().unwrap();
    assert_eq!(r.get_as::<i64>("users/alice", "age").unwrap(), Some(30));
}

#[test]
fn read_modify_write_is_atomic_in_one_transaction() {
    let db = ArborDb::create_in_memory().unwrap();
    let table = db.open_table("t").unwrap();

    {
        let w = table.write().unwrap();
        w.store_value("counter/n", &user(1)).unwrap();
        w.commit().unwrap();
    }

    // Increment without a separate read transaction: the read and the write share
    // one snapshot, so nothing can slip in between them.
    {
        let w = table.write().unwrap();
        let current = w.get_as::<i64>("counter/n", "age").unwrap().unwrap();
        w.store_value("counter/n", &user(current + 1)).unwrap();

        // The follow-up read already reflects the update.
        assert_eq!(w.get_as::<i64>("counter/n", "age").unwrap(), Some(current + 1));

        w.commit().unwrap();
    }

    let r = table.read().unwrap();
    assert_eq!(r.get_as::<i64>("counter/n", "age").unwrap(), Some(2));
}

#[test]
fn an_uncommitted_write_is_discarded_on_rollback() {
    let db = ArborDb::create_in_memory().unwrap();
    let table = db.open_table("t").unwrap();

    {
        let w = table.write().unwrap();
        w.store_value("users/ghost", &user(99)).unwrap();

        // The writer sees its own pending value...
        assert_eq!(w.get_as::<i64>("users/ghost", "age").unwrap(), Some(99));

        // ...but the transaction is dropped without committing.
    }

    // A reader never sees the rolled-back write.
    let r = table.read().unwrap();
    assert_eq!(r.get_as::<i64>("users/ghost", "age").unwrap(), None);
    assert!(!r.exists("users/ghost").unwrap());
}

#[test]
fn a_writer_exports_its_own_uncommitted_value() {
    let db = ArborDb::create_in_memory().unwrap();
    let table = db.open_table("t").unwrap();

    let w = table.write().unwrap();
    w.store_value("greeting", &Value::Leaf(Scalar::Str(String::from("hello"))))
        .unwrap();

    assert_eq!(w.export_to_json("greeting", None).unwrap(), "\"hello\"");

    w.commit().unwrap();
}

#[test]
fn rooted_write_reads_relative_paths() {
    let db = ArborDb::create_in_memory().unwrap();
    let table = db.open_table("t").unwrap();

    let w = table.write().unwrap();
    let users = w.rooted("users").unwrap();
    users.store_value("alice", &user(30)).unwrap();

    // The rooted write view reads its own uncommitted state, relative to the root.
    assert_eq!(users.get_as::<i64>("alice", "age").unwrap(), Some(30));
    assert!(users.exists("alice").unwrap());
    assert_eq!(users.load_value("alice").unwrap(), Some(user(30)));

    w.commit().unwrap();
}

#[test]
fn a_writer_reads_a_large_committed_value_as_a_reader_does() {
    let db = ArborDb::create_in_memory().unwrap();
    let table = db.open_table("t").unwrap();

    {
        let w = table.write().unwrap();
        w.store_value("files/big", &numbers(1, 100_000)).unwrap();
        w.store_value("files/small", &numbers(2, 4)).unwrap();
        w.store::<Vec<i64>>("files/list", &(0..50_000).collect()).unwrap();
        w.commit().unwrap();
    }

    let r = table.read().unwrap();
    let w = table.write().unwrap();

    // The writer navigates the committed entries in place, and finds what the reader does.
    for path in ["files/big", "files/small"] {
        assert_eq!(w.get(path, "xs[3]").unwrap(), r.get(path, "xs[3]").unwrap());
        assert_eq!(
            w.get_as::<i64>(path, "id").unwrap(),
            r.get_as::<i64>(path, "id").unwrap()
        );
        assert_eq!(w.kind(path).unwrap(), r.kind(path).unwrap());
        assert_eq!(w.load_value(path).unwrap(), r.load_value(path).unwrap());
    }

    assert_eq!(w.get("files/big", "xs[99999]").unwrap(), Some(Scalar::I64(99_999)));
    assert_eq!(w.get("files/big", "xs[100000]").unwrap(), None);
    assert_eq!(w.load_value("files/big").unwrap(), Some(numbers(1, 100_000)));
    assert_eq!(listed(w.ls("files").unwrap()), listed(r.ls("files").unwrap()));
    assert!(!w.exists("files/none").unwrap());

    // An accessor holds its own copy of the entry, so it outlives the transaction.
    let seq: Seq<'static, i64> = w.fetch("files/list").unwrap().unwrap();
    drop(w);

    assert_eq!(seq.len().unwrap(), 50_000);
    assert_eq!(seq.get(49_999).unwrap().unwrap().get().unwrap(), 49_999);
}

#[test]
fn a_mutable_accessor_reads_a_large_value_in_place_as_its_transaction_does() {
    let db = ArborDb::create_in_memory().unwrap();
    let table = db.open_table("t").unwrap();
    let large = |xs: Vec<i64>| BTreeMap::from([(String::from("xs"), xs)]);

    {
        let w = table.write().unwrap();
        w.store("files/big", &large((0..100_000).collect())).unwrap();
        w.commit().unwrap();
    }

    let w = table.write().unwrap();
    let map: MapMut<'_, Vec<i64>> = w.fetch_mut("files/big").unwrap().unwrap();
    assert_eq!(map.keys().unwrap(), ["xs"]);
    assert!(map.get("ys").unwrap().is_none());

    // The accessors read the value where it lies, and find what the transaction's own reads find.
    let xs: SeqMut<'_, i64> = map.get("xs").unwrap().unwrap();
    assert_eq!(xs.len().unwrap(), 100_000);
    assert!(xs.get(100_000).unwrap().is_none());
    assert_eq!(
        Some(xs.get(99_999).unwrap().unwrap().get().unwrap()),
        w.get_as::<i64>("files/big", "xs[99999]").unwrap()
    );

    // Each read finds the edits made before it, through an accessor or beside it.
    let third: LeafMut<'_, i64> = xs.get(3).unwrap().unwrap();
    third.set(&-3).unwrap();
    xs.push(&100_000).unwrap();
    assert_eq!(third.get().unwrap(), -3);
    assert_eq!(xs.len().unwrap(), 100_001);
    assert_eq!(w.get_as::<i64>("files/big", "xs[100000]").unwrap(), Some(100_000));

    w.store("files/big", &large(vec![7])).unwrap();
    assert_eq!(xs.len().unwrap(), 1);
    assert_eq!(xs.get(0).unwrap().unwrap().get().unwrap(), 7);
    assert_matches!(third.get(), Err(AdbError::PathNotFound(at)) if at == VPath::parse("xs[3]").unwrap());

    drop((third, xs, map));
    w.commit().unwrap();

    let r = table.read().unwrap();
    assert_eq!(r.load("files/big").unwrap(), Some(large(vec![7])));
}

#[test]
fn reads_interleave_with_the_writes_of_their_transaction() {
    let db = ArborDb::create_in_memory().unwrap();
    let table = db.open_table("t").unwrap();

    // Each read holds the transaction's tables for its own span alone, so every write in between opens them again.
    let w = table.write().unwrap();
    w.store_value("a/x", &user(1)).unwrap();
    assert_eq!(w.get_as::<i64>("a/x", "age").unwrap(), Some(1));

    w.mv("a/x", "b/y").unwrap();
    assert!(!w.exists("a/x").unwrap());
    assert_eq!(w.kind("b").unwrap(), Some(EntryKind::Dir));

    w.cp("b/y", "c/z").unwrap();
    assert_eq!(listed(w.ls("c").unwrap()), vec![(String::from("z"), EntryKind::File)]);

    assert!(w.rm("b").unwrap());
    assert_eq!(w.load_value("c/z").unwrap(), Some(user(1)));
    assert_eq!(w.export_to_json("c/z", None).unwrap(), "{\"age\":1}");

    w.commit().unwrap();

    let r = table.read().unwrap();
    assert!(!r.exists("b").unwrap());
    assert_eq!(r.load_value("c/z").unwrap(), Some(user(1)));
}

#[test]
fn a_writer_reads_the_entries_it_buffered() {
    let db = ArborDb::create_in_memory().unwrap();
    let table = db.open_table("t").unwrap();

    {
        let w = table.write().unwrap();
        w.store::<i64>("d/n", &1).unwrap();
        w.commit().unwrap();
    }

    // On an index-free database, the write-back cache holds a directory gaining a child and a file edited in place:
    // the commit alone writes them to the engine.
    let w = table.write().unwrap();
    w.store::<i64>("d/sub/m", &2).unwrap();
    {
        let n: LeafMut<'_, i64> = w.fetch_mut("d/n").unwrap().unwrap();
        n.set(&5).unwrap();
    }

    assert_eq!(w.kind("d").unwrap(), Some(EntryKind::Dir));
    assert_eq!(w.kind("d/sub").unwrap(), Some(EntryKind::Dir));
    assert_eq!(w.kind("d/n").unwrap(), Some(EntryKind::File));
    assert!(w.exists("d/sub/m").unwrap());
    assert_eq!(w.get_as::<i64>("d/n", "").unwrap(), Some(5));
    assert_eq!(w.load::<i64>("d/n").unwrap(), Some(5));
    assert_eq!(
        listed(w.ls("d").unwrap()),
        vec![
            (String::from("n"), EntryKind::File),
            (String::from("sub"), EntryKind::Dir),
        ]
    );

    // A fetched accessor takes its own copy, so it outlives the transaction — here rolled back.
    let n: Leaf<'static, i64> = w.fetch("d/n").unwrap().unwrap();
    let m: Leaf<'static, i64> = w.fetch("d/sub/m").unwrap().unwrap();
    drop(w);

    assert_eq!(n.get().unwrap(), 5);
    assert_eq!(m.get().unwrap(), 2);

    let r = table.read().unwrap();
    assert_eq!(r.load::<i64>("d/n").unwrap(), Some(1));
    assert!(!r.exists("d/sub").unwrap());
}

/// Reads, through mutable accessors of one write transaction of `table`,
/// the values the transaction stores, edits, overwrites and moves around them, then commits it.
fn read_through_accessors_as_their_transaction_writes(table: &Table) {
    {
        let w = table.write().unwrap();
        w.store::<i64>("d/value", &1).unwrap();
        w.commit().unwrap();
    }

    let w = table.write().unwrap();

    // A value stored earlier in the transaction is read through an accessor, as a committed one is.
    w.store::<i64>("d/fresh", &2).unwrap();
    let fresh: LeafMut<'_, i64> = w.fetch_mut("d/fresh").unwrap().unwrap();
    assert_eq!(fresh.get().unwrap(), 2);

    // An accessor reads its own edits, and the overwrites of its value made beside it.
    let value: LeafMut<'_, i64> = w.fetch_mut("d/value").unwrap().unwrap();
    assert_eq!(value.get().unwrap(), 1);

    value.set(&3).unwrap();
    assert_eq!(value.get().unwrap(), 3);

    w.store::<i64>("d/value", &4).unwrap();
    assert_eq!(value.get().unwrap(), 4);

    // Once its value is moved away, it reads what its path names: the value stored there next, not the one moved.
    w.mv("d/value", "d/moved").unwrap();
    w.store::<i64>("d/value", &5).unwrap();
    assert_eq!(value.get().unwrap(), 5);
    assert_eq!(w.load::<i64>("d/moved").unwrap(), Some(4));

    drop(fresh);
    drop(value);
    w.commit().unwrap();

    let r = table.read().unwrap();
    assert_eq!(r.load::<i64>("d/value").unwrap(), Some(5));
    assert_eq!(r.load::<i64>("d/moved").unwrap(), Some(4));
}

#[test]
fn a_read_through_a_mutable_accessor_returns_what_its_transaction_wrote_before() {
    let db = ArborDb::create_in_memory().unwrap();

    read_through_accessors_as_their_transaction_writes(&db.open_table("t").unwrap());
}

/// The index query surface works over a writer's uncommitted entries too.
#[cfg(feature = "derive")]
mod indexed {
    use arbordb::{
        data::Scalar,
        index::{IndexColumn, IndexDef},
        path::VPath,
        AData,
        ArborDb,
    };

    #[derive(AData, Debug, Clone, PartialEq)]
    struct Member {
        handle: String,
        age:    i64,
    }

    fn member(handle: &str, age: i64) -> Member {
        Member {
            handle: handle.into(),
            age,
        }
    }

    fn by_age() -> IndexDef {
        IndexDef::new(
            String::from("by_age"),
            String::from("members/*"),
            vec![IndexColumn::asc(VPath::root().child_name("age"))],
            false,
        )
    }

    #[test]
    fn a_writer_queries_its_own_uncommitted_index_entries() {
        let db = ArborDb::create_in_memory().unwrap();
        let table = db.open_table("t").unwrap();
        table.create_index(&by_age()).unwrap();

        let w = table.write().unwrap();
        w.store("members/alice", &member("alice", 30)).unwrap();
        w.store("members/bob", &member("bob", 40)).unwrap();

        // The index is maintained in this same transaction, so the writer's query
        // sees the not-yet-committed entities.
        let hits: Vec<Member> = w.find("by_age", &[Scalar::I64(30)]).unwrap();
        assert_eq!(hits, vec![member("alice", 30)]);

        let all: Vec<Member> = w.query("by_age").run().unwrap();
        assert_eq!(all, vec![member("alice", 30), member("bob", 40)]);

        w.commit().unwrap();
    }

    #[test]
    fn a_pending_query_sees_the_writes_made_before_it_runs() {
        let db = ArborDb::create_in_memory().unwrap();
        let table = db.open_table("t").unwrap();
        table.create_index(&by_age()).unwrap();

        let w = table.write().unwrap();
        w.store("members/alice", &member("alice", 30)).unwrap();

        // A query holds nothing open until it runs, so the transaction still writes while it is pending;
        // it then reads the state as it stands.
        let query = w.query("by_age").prefixed(&[Scalar::I64(40)]);
        w.store("members/bob", &member("bob", 40)).unwrap();

        let hits: Vec<Member> = query.run().unwrap();
        assert_eq!(hits, vec![member("bob", 40)]);

        w.commit().unwrap();
    }
}

/// A protected writer verifies the committed entries it reads, but trusts the ones it buffered.
#[cfg(feature = "permissions")]
mod protected {
    use arbordb::{data::LeafMut, entry::EntryKind, ArborDb};

    #[test]
    fn a_protected_writer_reads_the_entries_it_buffered() {
        let dir = tempfile::tempdir().unwrap();
        let db = ArborDb::create(dir.path().join("db.redb"))
            .unwrap()
            .change_password("pw")
            .unwrap();
        let table = db.open_table("t").unwrap();

        {
            let w = table.write().unwrap();
            w.store::<i64>("d/n", &1).unwrap();
            w.commit().unwrap();
        }

        let w = table.write().unwrap();
        w.store::<i64>("d/m", &2).unwrap();
        {
            let n: LeafMut<'_, i64> = w.fetch_mut("d/n").unwrap().unwrap();
            n.set(&5).unwrap();
        }

        // The buffered directory and file are sealed only at commit: reading them checks no tag,
        // while the root they are reached through, and the fresh file, verify against theirs.
        assert_eq!(w.kind("d").unwrap(), Some(EntryKind::Dir));
        assert_eq!(w.kind("d/n").unwrap(), Some(EntryKind::File));
        assert_eq!(w.get_as::<i64>("d/n", "").unwrap(), Some(5));
        assert_eq!(w.load::<i64>("d/m").unwrap(), Some(2));
        assert_eq!(w.ls("d").unwrap().len(), 2);

        w.commit().unwrap();

        // Sealed by the commit, they verify for a reader too.
        let r = table.read().unwrap();
        assert_eq!(r.get_as::<i64>("d/n", "").unwrap(), Some(5));
        assert_eq!(r.load::<i64>("d/m").unwrap(), Some(2));
    }

    #[test]
    fn a_protected_read_through_a_mutable_accessor_returns_what_its_transaction_wrote_before() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("db.redb");

        ArborDb::create(&path)
            .unwrap()
            .change_password("pw")
            .unwrap()
            .add_user("alice", "alice-pw", false)
            .unwrap();

        // A user other than the master, so that each read through an accessor checks her right on its value,
        // as well as the integrity of what the transaction did not write itself.
        let alice = ArborDb::open_with_authentication(&path, "alice", "alice-pw").unwrap();

        super::read_through_accessors_as_their_transaction_writes(&alice.open_table("t").unwrap());
    }
}
