//! Integration tests for the `entry-timestamps` feature: per-a-node created /
//! modified / accessed datetimes held in the reserved `$inodes` table.

#![cfg(feature = "entry-timestamps")]

use arbordb::{
    data::{LeafMut, MapMut, Scalar},
    ArborDb,
    Value,
};
use std::{collections::BTreeMap, thread::sleep, time::Duration};

fn leaf(n: i64) -> Value {
    Value::Leaf(Scalar::I64(n))
}

#[test]
fn rooted_views_forward_times_relative_to_the_root() {
    let db = ArborDb::create_in_memory().unwrap();
    let t = db.open_table("t").unwrap();

    {
        let w = t.write().unwrap();
        w.store_value("dir/file", &leaf(1)).unwrap();

        // The rooted write view reads the same times as the absolute path, on this
        // transaction's own uncommitted state.
        let dir = w.rooted("dir").unwrap();
        assert_eq!(dir.times("file").unwrap(), w.times("dir/file").unwrap());

        w.commit().unwrap();
    }

    let r = t.read().unwrap();
    let dir = r.rooted("dir").unwrap();
    assert_eq!(dir.times("file").unwrap(), r.times("dir/file").unwrap());
    assert!(dir.times("file").unwrap().is_some());
    assert!(dir.times("missing").unwrap().is_none());
}

#[test]
fn create_sets_all_three_times_together() {
    let db = ArborDb::create_in_memory().unwrap();
    let t = db.open_table("t").unwrap();

    let w = t.write().unwrap();
    w.store_value("a/b", &leaf(1)).unwrap();
    w.commit().unwrap();

    let times = t
        .read()
        .unwrap()
        .times("a/b")
        .unwrap()
        .expect("a stored file has times");

    // A freshly created a-node stamps all three from the same clock reading.
    assert_eq!(times.created(), times.modified());
    assert_eq!(times.created(), times.accessed());
}

#[test]
fn overwrite_bumps_modified_but_preserves_created_and_accessed() {
    let db = ArborDb::create_in_memory().unwrap();
    let t = db.open_table("t").unwrap();

    {
        let w = t.write().unwrap();
        w.store_value("a/b", &leaf(1)).unwrap();
        w.commit().unwrap();
    }
    let first = t.read().unwrap().times("a/b").unwrap().unwrap();

    // Advance the clock so the modified stamp is observably later.
    sleep(Duration::from_millis(5));

    {
        let w = t.write().unwrap();
        w.store_value("a/b", &leaf(2)).unwrap();
        w.commit().unwrap();
    }
    let second = t.read().unwrap().times("a/b").unwrap().unwrap();

    assert_eq!(
        second.created(),
        first.created(),
        "creation time is preserved across a rewrite"
    );

    assert!(
        second.modified() > first.modified(),
        "modification time advances on a rewrite"
    );

    assert_eq!(
        second.accessed(),
        first.accessed(),
        "a write does not bump the access time"
    );
}

#[test]
fn adding_a_child_bumps_the_parent_directory_modified_time() {
    let db = ArborDb::create_in_memory().unwrap();
    let t = db.open_table("t").unwrap();

    {
        let w = t.write().unwrap();
        w.store_value("dir/first", &leaf(1)).unwrap();
        w.commit().unwrap();
    }
    let before = t.read().unwrap().times("dir").unwrap().expect("a directory has times");

    sleep(Duration::from_millis(5));

    {
        let w = t.write().unwrap();
        w.store_value("dir/second", &leaf(2)).unwrap();
        w.commit().unwrap();
    }
    let after = t.read().unwrap().times("dir").unwrap().unwrap();

    assert_eq!(
        after.created(),
        before.created(),
        "the directory keeps its creation time"
    );

    assert!(
        after.modified() > before.modified(),
        "linking a new child bumps the directory"
    );
}

#[test]
fn mv_preserves_the_moved_node_times() {
    let db = ArborDb::create_in_memory().unwrap();
    let t = db.open_table("t").unwrap();

    {
        let w = t.write().unwrap();
        w.store_value("src/x", &leaf(1)).unwrap();
        w.commit().unwrap();
    }
    let before = t.read().unwrap().times("src/x").unwrap().unwrap();

    sleep(Duration::from_millis(5));

    {
        let w = t.write().unwrap();
        w.mv("src/x", "dst/y").unwrap();
        w.commit().unwrap();
    }
    let after = t.read().unwrap().times("dst/y").unwrap().unwrap();

    // A move relinks the same a-node — its identity and its timestamps are unchanged.
    assert_eq!(after.created(), before.created());
    assert_eq!(after.modified(), before.modified());
}

#[test]
fn times_is_none_for_an_absent_node() {
    let db = ArborDb::create_in_memory().unwrap();
    let t = db.open_table("t").unwrap();

    let w = t.write().unwrap();
    w.store_value("present", &leaf(1)).unwrap();
    w.commit().unwrap();

    assert!(t.read().unwrap().times("absent").unwrap().is_none());
}

#[test]
fn a_read_then_explicit_flush_advances_the_access_time() {
    let db = ArborDb::create_in_memory().unwrap();
    let t = db.open_table("t").unwrap();

    {
        let w = t.write().unwrap();
        w.store_value("a/b", &leaf(1)).unwrap();
        w.commit().unwrap();
    }
    // `times` is a metadata probe and does not itself count as an access.
    let created = t.read().unwrap().times("a/b").unwrap().unwrap();

    sleep(Duration::from_millis(5));

    {
        // A content read buffers a fresh access time; dropping the txn deposits it.
        let r = t.read().unwrap();
        let _ = r.load_value("a/b").unwrap();
    }
    db.flush_access_times().unwrap();

    let after = t.read().unwrap().times("a/b").unwrap().unwrap();
    assert_eq!(after.created(), created.created());
    assert_eq!(after.modified(), created.modified());
    assert!(
        after.accessed() > created.accessed(),
        "a read then flush advances the access time"
    );
}

#[test]
fn a_committed_write_flushes_buffered_access_times() {
    let db = ArborDb::create_in_memory().unwrap();
    let t = db.open_table("t").unwrap();

    {
        let w = t.write().unwrap();
        w.store_value("x", &leaf(1)).unwrap();
        w.commit().unwrap();
    }
    let before = t.read().unwrap().times("x").unwrap().unwrap();

    sleep(Duration::from_millis(5));

    {
        let r = t.read().unwrap();
        let _ = r.load_value("x").unwrap();
    }

    // An unrelated committed write piggybacks the pending access-time flush.
    {
        let w = t.write().unwrap();
        w.store_value("y", &leaf(2)).unwrap();
        w.commit().unwrap();
    }

    let after = t.read().unwrap().times("x").unwrap().unwrap();
    assert!(
        after.accessed() > before.accessed(),
        "a later committed write flushes buffered access times"
    );
}

#[test]
fn a_read_through_a_mutable_accessor_advances_the_access_time() {
    let db = ArborDb::create_in_memory().unwrap();
    let t = db.open_table("t").unwrap();
    let times = |path: &str| t.read().unwrap().times(path).unwrap().unwrap();

    {
        let map = BTreeMap::from([(String::from("key"), 2i64)]);
        let w = t.write().unwrap();
        w.store("leaf", &1i64).unwrap();
        w.store("map", &map).unwrap();
        w.commit().unwrap();
    }
    let before = [times("leaf"), times("map")];

    sleep(Duration::from_millis(5));

    // A read through an accessor is an access of its value, as a `load` is; the commit persists it.
    {
        let w = t.write().unwrap();
        let leaf: LeafMut<'_, i64> = w.fetch_mut("leaf").unwrap().unwrap();
        let map: MapMut<'_, i64> = w.fetch_mut("map").unwrap().unwrap();
        assert_eq!(leaf.get().unwrap(), 1);
        assert_eq!(map.keys().unwrap(), ["key"]);

        drop(leaf);
        drop(map);
        w.commit().unwrap();
    }

    for (before, after) in before.into_iter().zip([times("leaf"), times("map")]) {
        assert_eq!(after.modified(), before.modified(), "a read modifies nothing");
        assert!(
            after.accessed() > before.accessed(),
            "a read through an accessor advances the access time"
        );
    }
}

#[test]
fn a_write_through_a_mutable_accessor_does_not_bump_the_access_time() {
    let db = ArborDb::create_in_memory().unwrap();
    let t = db.open_table("t").unwrap();
    let times = |path: &str| t.read().unwrap().times(path).unwrap().unwrap();

    {
        let map = BTreeMap::from([(String::from("old"), vec![1i64])]);
        let w = t.write().unwrap();
        w.store("leaf", &1i64).unwrap();
        w.store("map", &map).unwrap();
        w.commit().unwrap();
    }
    let before = [times("leaf"), times("map")];

    sleep(Duration::from_millis(5));

    // An in-place scalar patch, then structural writes that each load the value to rewrite it whole:
    // `insert` removes the entry it replaces and makes room for a list, `remove` takes an entry away.
    {
        let w = t.write().unwrap();
        let leaf: LeafMut<'_, i64> = w.fetch_mut("leaf").unwrap().unwrap();
        let map: MapMut<'_, Vec<i64>> = w.fetch_mut("map").unwrap().unwrap();
        leaf.set(&2).unwrap();
        map.insert("new", &vec![2, 3]).unwrap();
        assert!(map.remove("old").unwrap());

        drop(leaf);
        drop(map);
        w.commit().unwrap();
    }

    for (before, after) in before.into_iter().zip([times("leaf"), times("map")]) {
        assert!(
            after.modified() > before.modified(),
            "a write through an accessor modifies its value"
        );
        assert_eq!(
            after.accessed(),
            before.accessed(),
            "a write does not bump the access time"
        );
    }
}

#[test]
fn a_structural_write_through_a_mutable_accessor_that_changes_nothing_modifies_nothing() {
    let db = ArborDb::create_in_memory().unwrap();
    let t = db.open_table("t").unwrap();
    let times = |path: &str| t.read().unwrap().times(path).unwrap().unwrap();

    {
        let map = BTreeMap::from([(String::from("old"), vec![1i64])]);
        let w = t.write().unwrap();
        w.store("map", &map).unwrap();
        w.commit().unwrap();
    }
    let before = times("map");

    sleep(Duration::from_millis(5));

    // Removing an entry the map does not hold, or putting an equal value in place of one it holds, writes nothing,
    // so the value keeps both its times.
    {
        let w = t.write().unwrap();
        let map: MapMut<'_, Vec<i64>> = w.fetch_mut("map").unwrap().unwrap();
        assert!(!map.remove("absent").unwrap());
        map.insert("old", &vec![1]).unwrap();

        drop(map);
        w.commit().unwrap();
    }

    let after = times("map");
    assert_eq!(
        after.modified(),
        before.modified(),
        "a write that changes nothing modifies nothing"
    );
    assert_eq!(after.accessed(), before.accessed(), "nor is it an access");
}

#[test]
fn flushing_access_times_is_a_noop_when_nothing_was_read() {
    let db = ArborDb::create_in_memory().unwrap();

    // No reads have buffered an access time, so the flush drains an empty batch.
    db.flush_access_times().unwrap();
}
