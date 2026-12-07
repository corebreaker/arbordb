//! Cold reads: a snapshot reading an a-node its caches do not hold — the first read
//! after a commit, a snapshot older than the latest commit, or an entry too large to
//! cache — reads the engine's page in place, and returns exactly what a warm,
//! cache-served read does, whatever the blob cache is configured to keep.

use arbordb::{
    data::{Scalar, Seq},
    entry::EntryKind,
    txn::ReadTxn,
    ArborDb,
    Table,
    Value,
};

use std::collections::BTreeMap;

/// A file holding `id` and a list `xs` of the integers `0..len`. Past about five
/// thousand elements its entry is too large for the default blob cache, so it is
/// always read in place.
fn numbers(id: i64, len: i64) -> Value {
    Value::Node(BTreeMap::from([
        (String::from("id"), Value::Leaf(Scalar::I64(id))),
        (
            String::from("xs"),
            Value::List((0..len).map(|x| Value::Leaf(Scalar::I64(x))).collect()),
        ),
    ]))
}

/// Every read surface over the files [`store_files`] writes, checked against `id`.
fn reads_everything(r: &ReadTxn, id: i64) {
    assert_eq!(r.get("files/big", "xs[99999]").unwrap(), Some(Scalar::I64(99_999)));
    assert_eq!(r.get_as::<i64>("files/big", "id").unwrap(), Some(id));
    assert_eq!(r.get_as::<i64>("files/small", "xs[3]").unwrap(), Some(3));
    assert_eq!(r.load_value("files/big").unwrap(), Some(numbers(id, 100_000)));
    assert_eq!(
        r.load::<Vec<i64>>("files/list").unwrap().map(|xs| xs.len()),
        Some(50_000)
    );

    assert_eq!(r.kind("files").unwrap(), Some(EntryKind::Dir));
    assert_eq!(r.kind("files/big").unwrap(), Some(EntryKind::File));
    assert!(r.exists("files/small").unwrap());
    assert!(!r.exists("files/none").unwrap());

    let listed: Vec<(String, EntryKind)> = r
        .ls("files")
        .unwrap()
        .into_iter()
        .map(|entry| (entry.name().to_string(), entry.kind()))
        .collect();
    assert_eq!(
        listed,
        vec![
            (String::from("big"), EntryKind::File),
            (String::from("list"), EntryKind::File),
            (String::from("small"), EntryKind::File),
        ]
    );

    let seq: Seq<'static, i64> = r.fetch("files/list").unwrap().unwrap();
    assert_eq!(seq.len().unwrap(), 50_000);
    assert_eq!(seq.get(49_999).unwrap().unwrap().get().unwrap(), 49_999);
}

/// Stores the three files of [`reads_everything`] under `id`.
fn store_files(table: &Table, id: i64) {
    let w = table.write().unwrap();
    w.store_value("files/big", &numbers(id, 100_000)).unwrap();
    w.store_value("files/small", &numbers(id, 4)).unwrap();
    w.store::<Vec<i64>>("files/list", &(0..50_000).collect()).unwrap();
    w.commit().unwrap();
}

#[test]
fn every_read_returns_the_same_cold_and_warm() {
    let db = ArborDb::create_in_memory().unwrap();
    let table = db.open_table("t").unwrap();
    store_files(&table, 1);

    // The first snapshot after the commit reads cold; the same reads again are warm.
    let r = table.read().unwrap();
    reads_everything(&r, 1);
    reads_everything(&r, 1);
    drop(r);

    // An unrelated commit retires the caches: the next snapshot reads cold again.
    let w = table.write().unwrap();
    w.store_value("other", &numbers(0, 1)).unwrap();
    w.commit().unwrap();

    let r = table.read().unwrap();
    reads_everything(&r, 1);
}

#[test]
fn a_snapshot_older_than_the_latest_commit_still_reads_its_own_version() {
    let db = ArborDb::create_in_memory().unwrap();
    let table = db.open_table("t").unwrap();
    store_files(&table, 1);

    let old = table.read().unwrap();
    reads_everything(&old, 1);

    // Later commits rewrite every file; a newer snapshot warms the caches with them.
    store_files(&table, 2);
    store_files(&table, 3);

    let new = table.read().unwrap();
    reads_everything(&new, 3);

    // The caches no longer serve the old snapshot, which reads its pages instead.
    reads_everything(&old, 1);
    reads_everything(&new, 3);
}

#[test]
fn every_read_returns_the_same_whatever_the_blob_cache_keeps() {
    // No entry at all, then every entry, however large.
    let mut nothing = ArborDb::builder();
    nothing.blob_cache_max_entry_size(0);

    let mut everything = ArborDb::builder();
    everything
        .blob_cache_max_entry_size(usize::MAX)
        .blob_cache_size(usize::MAX);

    for builder in [nothing, everything] {
        let db = builder.create_in_memory().unwrap();
        let table = db.open_table("t").unwrap();
        store_files(&table, 1);

        let old = table.read().unwrap();
        reads_everything(&old, 1);
        reads_everything(&old, 1);

        store_files(&table, 2);

        let new = table.read().unwrap();
        reads_everything(&new, 2);
        reads_everything(&new, 2);
        reads_everything(&old, 1);
    }
}

#[test]
fn a_fetched_accessor_outlives_its_snapshot_and_later_rewrites() {
    let db = ArborDb::create_in_memory().unwrap();
    let table = db.open_table("t").unwrap();

    let w = table.write().unwrap();
    w.store::<Vec<i64>>("list", &(0..50_000).collect()).unwrap();
    w.commit().unwrap();

    // Too large for the blob cache: the accessor takes its own copy of the page.
    let seq: Seq<'static, i64> = {
        let r = table.read().unwrap();

        r.fetch("list").unwrap().unwrap()
    };

    // With the snapshot gone, rewrites free its pages and reuse them; the accessor
    // must not hold any of them.
    for round in 1..=20 {
        let w = table.write().unwrap();
        w.store::<Vec<i64>>("list", &(round..round + 50_000).collect()).unwrap();
        w.commit().unwrap();
    }

    assert_eq!(seq.len().unwrap(), 50_000);
    assert_eq!(seq.get(0).unwrap().unwrap().get().unwrap(), 0);
    assert_eq!(seq.get(49_999).unwrap().unwrap().get().unwrap(), 49_999);

    let r = table.read().unwrap();
    assert_eq!(r.get_as::<i64>("list", "[0]").unwrap(), Some(20));
}
