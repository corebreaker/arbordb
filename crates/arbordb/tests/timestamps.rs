//! Integration tests for the `entry-timestamps` feature: per-a-node created /
//! modified / accessed datetimes held in the reserved `$inodes` table.

#![cfg(feature = "entry-timestamps")]

use std::{
    assert_matches,
    collections::{BTreeMap, BTreeSet},
    ops::Range,
    sync::Arc,
    thread::sleep,
    time::Duration,
};

use arbordb::{
    access::{self, Reader, Writer},
    data::{AIdentifiable, AMut, DocumentMut, IntervalMut, Leaf, LeafMut, MapMut, Scalar, SetMut, TaggedMut},
    entry::EntryKind,
    export::{JsonExporter, YamlExporter},
    index::{IndexColumn, IndexDef},
    path::{Location, VPath},
    txn::{FoundEntry, IndexQuery},
    AdbError,
    AdbResult,
    ArborDb,
    FKey,
    NodeKind,
    Table,
    Value,
};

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
    assert_eq!(after.accessed(), before.accessed());
}

#[test]
fn a_move_keeps_the_time_of_what_its_transaction_changed_before_it() {
    let db = ArborDb::create_in_memory().unwrap();
    let t = db.open_table("t").unwrap();
    let times = |path: &str| t.read().unwrap().times(path).unwrap().unwrap();

    {
        let w = t.write().unwrap();
        w.store("src/edited", &BTreeMap::from([(String::from("n"), 1i64)]))
            .unwrap();
        w.store_value("src/dir/file", &leaf(1)).unwrap();
        w.store_value("src/untouched/file", &leaf(1)).unwrap();
        w.commit().unwrap();
    }
    let before = ["src/edited", "src/dir", "src/untouched"].map(times);

    sleep(Duration::from_millis(5));

    // The transaction holds the file that it edits and the directory that it fills until it commits:
    // each of them was modified, and has moved since.
    {
        let w = t.write().unwrap();
        let edited: MapMut<'_, i64> = w.fetch_mut("src/edited").unwrap().unwrap();
        edited.insert("n", &2).unwrap();
        drop(edited);
        w.store_value("src/dir/other", &leaf(2)).unwrap();

        for name in ["edited", "dir", "untouched"] {
            w.mv(format!("src/{name}"), format!("dst/{name}")).unwrap();
        }
        w.commit().unwrap();
    }
    let after = ["dst/edited", "dst/dir", "dst/untouched"].map(times);

    for (before, after) in before.iter().zip(&after) {
        assert_eq!(after.created(), before.created());
        assert_eq!(after.accessed(), before.accessed());
    }

    assert!(after[0].modified() > before[0].modified(), "the file was edited");
    assert!(after[1].modified() > before[1].modified(), "the directory was filled");
    assert_eq!(
        after[2].modified(),
        before[2].modified(),
        "nothing changed in the other directory"
    );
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
        w.store("set", &BTreeSet::from([1i64, 2])).unwrap();
        w.store("document", &leaf(3)).unwrap();
        w.store("range", &(4i64..5)).unwrap();
        w.store("wide", &("x".repeat(100_000)..String::from("y"))).unwrap();
        w.commit().unwrap();
    }
    let paths = ["leaf", "map", "set", "document", "range", "wide"];
    let before = paths.map(times);

    sleep(Duration::from_millis(5));

    // A read through an accessor is an access of its value, as a `load` is; the commit persists it.
    // So is a look-up in a set, or the read of a range, which go to a copy of the file unless it is a large one,
    // and a value read whole.
    {
        let w = t.write().unwrap();
        let leaf: LeafMut<'_, i64> = w.fetch_mut("leaf").unwrap().unwrap();
        let map: MapMut<'_, i64> = w.fetch_mut("map").unwrap().unwrap();
        let set: SetMut<'_, i64> = w.fetch_mut("set").unwrap().unwrap();
        let document: DocumentMut<'_> = w.fetch_mut("document").unwrap().unwrap();
        let range: IntervalMut<'_, Range<i64>> = w.fetch_mut("range").unwrap().unwrap();
        let wide: IntervalMut<'_, Range<String>> = w.fetch_mut("wide").unwrap().unwrap();
        assert_eq!(leaf.get().unwrap(), 1);
        assert_eq!(map.keys().unwrap(), ["key"]);
        assert!(set.contains(&2).unwrap());
        assert_eq!(document.get().unwrap(), self::leaf(3));
        assert_eq!(range.get().unwrap(), 4..5);
        assert_eq!(wide.get().unwrap().end, "y");

        drop((leaf, map, set, document, range, wide));
        w.commit().unwrap();
    }

    for ((path, before), after) in paths.into_iter().zip(before).zip(paths.map(times)) {
        assert_eq!(
            after.modified(),
            before.modified(),
            "a read of `{path}` modifies nothing"
        );
        assert!(
            after.accessed() > before.accessed(),
            "a read of `{path}` through an accessor advances the access time"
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
        w.store("document", &map).unwrap();
        w.store("range", &(4i64..5)).unwrap();
        w.store("result", &Ok::<i64, String>(6)).unwrap();
        w.commit().unwrap();
    }
    let paths = ["leaf", "map", "document", "range", "result"];
    let before = paths.map(times);

    sleep(Duration::from_millis(5));

    // An in-place scalar patch, then structural writes that each load the value to rewrite it whole:
    // `insert` removes the entry it replaces and makes room for a list, `remove` takes an entry away,
    // and a document is set to a value of another shape.
    {
        let w = t.write().unwrap();
        let leaf: LeafMut<'_, i64> = w.fetch_mut("leaf").unwrap().unwrap();
        let map: MapMut<'_, Vec<i64>> = w.fetch_mut("map").unwrap().unwrap();
        leaf.set(&2).unwrap();
        map.insert("new", &vec![2, 3]).unwrap();
        assert!(map.remove("old").unwrap());

        let document: DocumentMut<'_> = w.fetch_mut("document").unwrap().unwrap();
        document.set(&Value::List(vec![self::leaf(1)])).unwrap();

        let range: IntervalMut<'_, Range<i64>> = w.fetch_mut("range").unwrap().unwrap();
        range.set(&(5..6)).unwrap();

        let result: TaggedMut<'_, Result<i64, String>> = w.fetch_mut("result").unwrap().unwrap();
        result.set(&Err(String::from("no"))).unwrap();

        drop((leaf, map, document, range, result));
        w.commit().unwrap();
    }

    for ((path, before), after) in paths.into_iter().zip(before).zip(paths.map(times)) {
        assert!(
            after.modified() > before.modified(),
            "a write of `{path}` through an accessor modifies its value"
        );
        assert_eq!(
            after.accessed(),
            before.accessed(),
            "a write of `{path}` does not bump the access time"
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
        w.store("set", &BTreeSet::from([1i64, 2])).unwrap();
        w.commit().unwrap();
    }
    let before = [times("map"), times("set")];

    sleep(Duration::from_millis(5));

    // Removing an entry the map does not hold, or putting an equal value in place of one it holds, writes nothing,
    // so the value keeps the time of its last change. What it reads to find so is no access either.
    {
        let w = t.write().unwrap();
        let map: MapMut<'_, Vec<i64>> = w.fetch_mut("map").unwrap().unwrap();
        assert!(!map.remove("absent").unwrap());
        map.insert("old", &vec![1]).unwrap();

        // Nor does a file set whole to a value equal to its own.
        let document: DocumentMut<'_> = w.fetch_mut("map").unwrap().unwrap();
        let equal = BTreeMap::from([(String::from("old"), Value::List(vec![leaf(1)]))]);
        document.set(&Value::Node(equal)).unwrap();

        // Nor does removing an element that the set does not hold, or inserting one that it holds.
        let set: SetMut<'_, i64> = w.fetch_mut("set").unwrap().unwrap();
        assert!(!set.remove(&3).unwrap());
        assert!(!set.insert(&2).unwrap());

        drop((map, document, set));
        w.commit().unwrap();
    }

    for (before, after) in before.into_iter().zip([times("map"), times("set")]) {
        assert_eq!(
            after.modified(),
            before.modified(),
            "a write that changes nothing modifies nothing"
        );
        assert_eq!(after.accessed(), before.accessed(), "nor is it an access");
    }
}

/// Makes through `$txn`, a transaction or a view, the read named `$read`, at `$locations`:
/// that of a directory, and that of the file that it holds beside another one.
macro_rules! read_at {
    ($txn:expr, $read:expr, $locations:expr) => {{
        let (txn, [dir, file]): (_, &[Location; 2]) = (&$txn, $locations);

        match $read {
            "load" => assert_eq!(txn.load(file).unwrap(), Some(1i64)),
            "load_value" => assert_eq!(txn.load_value(file).unwrap(), Some(leaf(1))),
            "fetch" => {
                let fetched: Option<Leaf<'static, i64>> = txn.fetch(file).unwrap();
                assert!(fetched.is_some());
            }
            "get" => assert_eq!(txn.get(file, "").unwrap(), Some(Scalar::I64(1))),
            "export_to_json" => assert_eq!(txn.export_to_json(file, None).unwrap(), "1"),
            "export_to_yaml" => assert_eq!(txn.export_to_yaml(file).unwrap().trim_end(), "1"),
            "ls" => assert_eq!(txn.ls(dir).unwrap().len(), 2),
            "kind" => assert_eq!(txn.kind(file).unwrap(), Some(EntryKind::File)),
            "exists" => assert!(txn.exists(dir).unwrap()),
            "times" => assert!(txn.times(file).unwrap().is_some()),
            "link" => assert!(txn.link::<i64>(file).unwrap().is_some()),
            "key_of, path_of" => match txn.path_of(file) {
                Ok(path) => assert!(txn.key_of(path.unwrap()).unwrap().is_some()),
                // From another table, no path leads there.
                Err(error) => assert_matches!(error, AdbError::CannotAccess(_)),
            },
            "load, of a directory" => {
                assert_matches!(txn.load::<i64>(dir), Err(AdbError::CannotAccess(_)));
            }
            "export_to_json, of a directory" => {
                assert_matches!(txn.export_to_json(dir, None), Err(AdbError::CannotAccess(_)));
            }
            read => panic!("no read is named {read}"),
        }
    }};
}

#[test]
fn a_read_by_a_key_or_by_a_link_is_an_access_of_its_a_node_alone() {
    // What each read is an access of, among the root, the directory, the file, and the other one beside it.
    let of_the_file = [false, false, true, false];
    let of_the_directory = [false, true, false, false];
    let of_none = [false; 4];
    let reads = [
        ("load", of_the_file),
        ("load_value", of_the_file),
        ("fetch", of_the_file),
        ("get", of_the_file),
        ("export_to_json", of_the_file),
        ("export_to_yaml", of_the_file),
        ("ls", of_the_directory),
        ("kind", of_none),
        ("exists", of_none),
        ("times", of_none),
        ("link", of_none),
        ("key_of, path_of", of_none),
        // Each reads the entry of the directory, to find that it holds no value.
        ("load, of a directory", of_the_directory),
        ("export_to_json, of a directory", of_the_directory),
    ];

    let fill = |db: &ArborDb| {
        let w = db.open_table("t").unwrap().write().unwrap();
        w.store_value("dir/file", &leaf(1)).unwrap();
        w.store_value("dir/other", &leaf(1)).unwrap();
        w.commit().unwrap();
    };
    let databases = [
        {
            let db = ArborDb::create_in_memory().unwrap();
            fill(&db);

            db
        },
        // There, each directory on the way to the a-node is checked as well, which is no access of it.
        #[cfg(feature = "permissions")]
        {
            let master = ArborDb::create_in_memory().unwrap().change_password("pw").unwrap();
            fill(&master);
            master.add_user("alice", "a", false).unwrap();

            master.with_authentication("alice", "a").unwrap()
        },
    ];

    // A key leads there from its own table alone, and a link from another one too.
    let own = ["a snapshot", "a view of one", "a writer", "a view of one that writes"];
    let from_another = ["a snapshot of another table", "a writer of another table"];

    for db in databases {
        let [t, u] = ["t", "u"].map(|name| db.open_table(name).unwrap());
        let times = || {
            let r = t.read().unwrap();

            ["", "dir", "dir/file", "dir/other"].map(|path| r.times(path).unwrap().unwrap())
        };
        let keys = ["dir", "dir/file"].map(|path| t.read().unwrap().key_of(path).unwrap().unwrap());
        let links = keys.map(|key| -> FKey { key.to_string().replace("key:", "fkey:t:").parse().unwrap() });

        let by_key = own.map(|through| (keys.map(Location::from), through));
        let by_link = own.into_iter().chain(from_another);
        let by_link = by_link.map(|through| (links.clone().map(Location::from), through));
        let ways: Vec<([Location; 2], &str)> = by_key.into_iter().chain(by_link).collect();

        for (read, accessed) in reads {
            for (at, through) in &ways {
                let before = times();
                sleep(Duration::from_millis(5));

                {
                    let table = if from_another.contains(through) { &u } else { &t };
                    let r = table.read().unwrap();
                    let w = table.write().unwrap();
                    match *through {
                        "a snapshot" | "a snapshot of another table" => read_at!(r, read, at),
                        "a view of one" => read_at!(r.rooted("dir").unwrap(), read, at),
                        "a writer" | "a writer of another table" => read_at!(w, read, at),
                        _ => read_at!(w.rooted("dir").unwrap(), read, at),
                    }
                    w.commit().unwrap();
                }
                db.flush_access_times().unwrap();

                let after = times();
                let later = [0, 1, 2, 3].map(|at| after[at].accessed() > before[at].accessed());
                assert_eq!(later, accessed, "{read}, through {through}, at {at:?}");
            }
        }
    }
}

#[test]
fn flushing_access_times_is_a_noop_when_nothing_was_read() {
    let db = ArborDb::create_in_memory().unwrap();

    // No reads have buffered an access time, so the flush drains an empty batch.
    db.flush_access_times().unwrap();
}

/// A mutable accessor of the caller's own, which keeps the writer `fetch_mut` opens it on.
struct Raw<'t> {
    /// The writer of the accessor, the cursor of `fetch_mut`.
    writer: Arc<dyn Writer + 't>,
    /// The path the accessor was opened at, the root of the value.
    base:   VPath,
}

impl AIdentifiable for Raw<'_> {
    fn path(&self) -> &VPath {
        &self.base
    }
}

impl<'t> AMut<'t> for Raw<'t> {
    fn open(writer: Arc<dyn Writer + 't>, base: VPath) -> Self {
        Self {
            writer,
            base,
        }
    }
}

/// A writer of the caller's own that passes every call on to the writer it wraps.
struct Wrapper<'t>(Arc<dyn Writer + 't>);

impl Reader for Wrapper<'_> {
    fn scalar_at(&self, at: &VPath) -> AdbResult<Option<Scalar>> {
        self.0.scalar_at(at)
    }

    fn kind_at(&self, at: &VPath) -> AdbResult<Option<NodeKind>> {
        self.0.kind_at(at)
    }

    fn len_at(&self, at: &VPath) -> AdbResult<usize> {
        self.0.len_at(at)
    }

    fn keys_at(&self, at: &VPath) -> AdbResult<Vec<String>> {
        self.0.keys_at(at)
    }

    fn exists_at(&self, at: &VPath) -> AdbResult<bool> {
        self.0.exists_at(at)
    }
}

impl Writer for Wrapper<'_> {
    fn put_scalar(&self, at: &VPath, scalar: Scalar) -> AdbResult<()> {
        self.0.put_scalar(at, scalar)
    }

    fn ensure_container(&self, at: &VPath, list: bool) -> AdbResult<()> {
        self.0.ensure_container(at, list)
    }

    fn remove(&self, at: &VPath) -> AdbResult<bool> {
        self.0.remove(at)
    }
}

// The wrapper of the test holds the cursor behind an `Arc<dyn Writer>`, which is neither `Send` nor `Sync`.
#[allow(clippy::arc_with_non_send_sync)]
#[test]
fn a_value_stored_with_access_store_is_no_access_through_a_cursor_nor_through_a_writer_that_wraps_one() {
    let db = ArborDb::create_in_memory().unwrap();
    let t = db.open_table("t").unwrap();
    let times = |path: &str| t.read().unwrap().times(path).unwrap().unwrap();

    {
        let w = t.write().unwrap();
        w.store("direct", &BTreeMap::from([(String::from("n"), 1i64)])).unwrap();
        w.store("wrapped", &BTreeMap::from([(String::from("n"), 1i64)]))
            .unwrap();
        w.commit().unwrap();
    }
    let before = [times("direct"), times("wrapped")];

    sleep(Duration::from_millis(5));

    // The cursor takes a copy of its file's entry for a write, and a writer that wraps it stores write by write:
    // neither reads the value for the caller, so neither is an access.
    {
        let w = t.write().unwrap();
        let n = VPath::root().child_name("n");

        let direct: Raw<'_> = w.fetch_mut("direct").unwrap().unwrap();
        access::store(&direct.writer, &n, &2i64).unwrap();

        let wrapped: Raw<'_> = w.fetch_mut("wrapped").unwrap().unwrap();
        let wrapper: Arc<dyn Writer + '_> = Arc::new(Wrapper(Arc::clone(&wrapped.writer)));
        access::store(&wrapper, &n, &2i64).unwrap();

        drop((direct, wrapped, wrapper));
        w.commit().unwrap();
    }

    for (before, after) in before.into_iter().zip([times("direct"), times("wrapped")]) {
        assert!(after.modified() > before.modified(), "the store modifies its value");
        assert_eq!(after.accessed(), before.accessed(), "the store is no access");
    }
}

#[test]
fn a_value_stored_with_access_store_that_changes_nothing_modifies_nothing() {
    let db = ArborDb::create_in_memory().unwrap();
    let t = db.open_table("t").unwrap();
    let times = |path: &str| t.read().unwrap().times(path).unwrap().unwrap();

    {
        let w = t.write().unwrap();
        w.store("v", &BTreeMap::from([(String::from("n"), 1i64)])).unwrap();
        w.commit().unwrap();
    }
    let before = times("v");

    sleep(Duration::from_millis(5));

    // The store writes `n` over itself, which leaves the copy of the file's entry as it was: nothing is written.
    {
        let w = t.write().unwrap();
        let raw: Raw<'_> = w.fetch_mut("v").unwrap().unwrap();
        access::store(&raw.writer, &VPath::root().child_name("n"), &1i64).unwrap();

        drop(raw);
        w.commit().unwrap();
    }

    assert_eq!(
        times("v").modified(),
        before.modified(),
        "a store that changes nothing modifies nothing"
    );
}

/// A user: an age, which the index `by_age` keys.
type User = BTreeMap<String, i64>;

/// A way to run a query of the index `by_age` on a table, for the users whose leading columns equal the values given:
/// the transaction it runs through ends before it returns, a write transaction by its commit.
type Query = fn(&Table, &[Scalar]) -> Vec<User>;

fn user(age: i64) -> User {
    BTreeMap::from([(String::from("age"), age)])
}

/// Registers on `table` the index `by_age`: the users that `pattern` matches, by their age.
fn index_by_age(table: &Table, pattern: &str) {
    let columns = vec![IndexColumn::asc(VPath::root().child_name("age"))];
    let def = IndexDef::new(String::from("by_age"), String::from(pattern), columns, false);

    table.create_index(&def).unwrap();
}

/// The users that the entries of a query of the index `by_age` tell.
fn users_of(entries: Vec<FoundEntry>) -> Vec<User> {
    entries
        .iter()
        .map(|entry| match entry.columns() {
            [Scalar::I64(age)] => user(*age),
            columns => panic!("no age in {columns:?}"),
        })
        .collect()
}

/// Every way to run a query of the index `by_age` that reads the values that it finds, each beside its name:
/// `find`, `run` and `run_entries`, through a `ReadTxn` and through a `WriteTxn`.
fn queries() -> [(&'static str, Query); 6] {
    [
        ("ReadTxn::find", |table, values| {
            table.read().unwrap().find("by_age", values).unwrap()
        }),
        ("ReadTxn::query", |table, values| {
            table.read().unwrap().query("by_age").prefixed(values).run().unwrap()
        }),
        ("WriteTxn::find", |table, values| {
            let w = table.write().unwrap();
            let found = w.find("by_age", values).unwrap();
            w.commit().unwrap();

            found
        }),
        ("WriteTxn::query", |table, values| {
            let w = table.write().unwrap();
            let found = w.query("by_age").prefixed(values).run().unwrap();
            w.commit().unwrap();

            found
        }),
        ("ReadTxn::query, its entries", |table, values| {
            let r = table.read().unwrap();

            users_of(r.query("by_age").prefixed(values).run_entries().unwrap())
        }),
        ("WriteTxn::query, its entries", |table, values| {
            let w = table.write().unwrap();
            let found = w.query("by_age").prefixed(values).run_entries().unwrap();
            w.commit().unwrap();

            users_of(found)
        }),
    ]
}

#[test]
fn an_index_query_records_an_access_of_each_value_it_returns() {
    let db = ArborDb::create_in_memory().unwrap();
    let t = db.open_table("t").unwrap();
    let times = |path: &str| t.read().unwrap().times(path).unwrap().unwrap();

    index_by_age(&t, "users/*");
    {
        let w = t.write().unwrap();
        w.store("users/ann", &user(30)).unwrap();
        w.store("users/bob", &user(40)).unwrap();
        w.commit().unwrap();
    }

    for (way, query) in queries() {
        let before = [times("users/ann"), times("users/bob")];
        sleep(Duration::from_millis(5));

        // The query reads the value of `ann`, whose age the prefix matches, and leaves `bob` out.
        assert_eq!(query(&t, &[Scalar::I64(30)]), [user(30)], "{way}");
        db.flush_access_times().unwrap();

        let [ann, bob] = [times("users/ann"), times("users/bob")];
        assert_eq!(ann.modified(), before[0].modified(), "{way}: a read modifies nothing");
        assert!(
            ann.accessed() > before[0].accessed(),
            "{way}: the query reads the value it returns"
        );
        assert_eq!(bob, before[1], "{way}: the query reads no value it leaves out");
    }
}

#[test]
fn an_index_query_records_no_access_of_a_value_out_of_its_range_nor_past_its_limit() {
    let db = ArborDb::create_in_memory().unwrap();
    let t = db.open_table("t").unwrap();
    let names = ["ann", "bob", "cid", "dan"];
    let times = || {
        let r = t.read().unwrap();

        names.map(|name| r.times(format!("users/{name}")).unwrap().unwrap())
    };

    index_by_age(&t, "users/*");
    {
        let w = t.write().unwrap();
        for (name, age) in std::iter::zip(names, [10, 20, 30, 40]) {
            w.store(format!("users/{name}"), &user(age)).unwrap();
        }
        w.commit().unwrap();
    }

    // The two ways to run a query that read the values that it finds.
    type Way = fn(IndexQuery<'_>) -> Vec<User>;
    let ways: [(&str, Way); 2] = [
        ("run", |query| query.run().unwrap()),
        ("run_entries", |query| users_of(query.run_entries().unwrap())),
    ];

    for (way, run) in ways {
        for in_a_write in [false, true] {
            let before = times();
            sleep(Duration::from_millis(5));

            // From 20 on, two of the three users, the last ones.
            let asked = |query: IndexQuery<'_>| run(query.range(Scalar::I64(20)..).reversed().limit(2));
            let found = if in_a_write {
                let w = t.write().unwrap();
                let found = asked(w.query("by_age"));
                w.commit().unwrap();

                found
            } else {
                asked(t.read().unwrap().query("by_age"))
            };
            assert_eq!(found, [user(40), user(30)], "{way}");

            db.flush_access_times().unwrap();
            let after = times();
            let accessed = [0, 1, 2, 3].map(|at| after[at].accessed() > before[at].accessed());
            assert_eq!(accessed, [false, false, true, true], "{way}");
        }
    }
}

#[test]
fn an_index_query_records_no_access_of_an_entity_out_of_its_scope_nor_of_a_directory() {
    let db = ArborDb::create_in_memory().unwrap();
    let t = db.open_table("t").unwrap();
    let times = |path: &str| t.read().unwrap().times(path).unwrap().unwrap();

    // The pattern matches the directory `teams/red/sub` too, which the index keys by no age.
    index_by_age(&t, "teams/*/*");
    {
        let w = t.write().unwrap();
        w.store("teams/red/ann", &user(30)).unwrap();
        w.store("teams/red/sub/cat", &user(50)).unwrap();
        w.store("teams/blue/bob", &user(40)).unwrap();
        w.commit().unwrap();
    }

    // A rooted view keeps the entities of the index at or under its root alone.
    let rooted: [(&str, Query); 3] = [
        ("RootedRead::find", |table, values| {
            let r = table.read().unwrap();

            r.rooted("teams/red").unwrap().find("by_age", values).unwrap()
        }),
        ("RootedWrite::query", |table, values| {
            let w = table.write().unwrap();
            let found = w
                .rooted("teams/red")
                .unwrap()
                .query("by_age")
                .prefixed(values)
                .run()
                .unwrap();
            w.commit().unwrap();

            found
        }),
        ("RootedRead::query, its entries", |table, values| {
            let r = table.read().unwrap();
            let red = r.rooted("teams/red").unwrap();

            users_of(red.query("by_age").prefixed(values).run_entries().unwrap())
        }),
    ];

    let paths = ["teams/red/ann", "teams/red/sub", "teams/blue/bob"];
    for (way, query) in rooted {
        let before = paths.map(times);
        sleep(Duration::from_millis(5));

        // Every entity of the index under the root: `ann`, and `sub`, a directory, which has no value to return.
        assert_eq!(query(&t, &[]), [user(30)], "{way}");
        db.flush_access_times().unwrap();

        let [ann, sub, bob] = paths.map(times);
        assert!(
            ann.accessed() > before[0].accessed(),
            "{way}: the query reads the value it returns"
        );
        assert_eq!(sub, before[1], "{way}: the query reads no directory");
        assert_eq!(bob, before[2], "{way}: the query reads no value out of its scope");
    }
}

#[test]
fn a_query_of_keys_of_paths_or_of_their_number_is_an_access_of_no_a_node() {
    let databases = [
        ArborDb::create_in_memory().unwrap(),
        // There, a query resolves each path, whose directories it reads to go down them.
        #[cfg(feature = "permissions")]
        ArborDb::create_in_memory().unwrap().change_password("pw").unwrap(),
    ];

    for db in databases {
        let t = db.open_table("t").unwrap();
        index_by_age(&t, "users/*");
        {
            let w = t.write().unwrap();
            w.store("users/ann", &user(30)).unwrap();
            w.store("users/bob", &user(40)).unwrap();
            w.commit().unwrap();
        }

        let times = || {
            let r = t.read().unwrap();

            ["", "users", "users/ann", "users/bob"].map(|path| r.times(path).unwrap().unwrap())
        };

        let before = times();
        sleep(Duration::from_millis(5));

        {
            let r = t.read().unwrap();
            assert_eq!(r.query("by_age").run_keys().unwrap().len(), 2);
            assert_eq!(r.query("by_age").run_paths().unwrap().len(), 2);
            assert_eq!(r.query("by_age").count().unwrap(), 2);
        }

        let w = t.write().unwrap();
        assert_eq!(w.query("by_age").run_keys().unwrap().len(), 2);
        assert_eq!(w.query("by_age").run_paths().unwrap().len(), 2);
        assert_eq!(w.query("by_age").count().unwrap(), 2);
        w.commit().unwrap();

        db.flush_access_times().unwrap();
        assert_eq!(times(), before);
    }
}

#[test]
fn an_index_query_that_fails_records_an_access_of_each_value_that_it_read_before() {
    use redb::{Database, ReadableTable, TableDefinition};

    const INDEX: TableDefinition<&[u8], &[u8]> = TableDefinition::new("$index");

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("db.redb");

    {
        let t = ArborDb::create(&path).unwrap().open_table("t").unwrap();
        index_by_age(&t, "users/*");

        let w = t.write().unwrap();
        w.store("users/ann", &user(30)).unwrap();
        w.store("users/bob", &user(40)).unwrap();
        w.store_value("users/cid", &leaf(1)).unwrap();
        w.commit().unwrap();
    }

    // The rows of the index lead to `cid`, which has no age, then to `ann` and to `bob`, whose name loses its end.
    {
        let raw = Database::open(&path).unwrap();
        let txn = raw.begin_write().unwrap();
        {
            let mut index = txn.open_table(INDEX).unwrap();
            let last = index.last().unwrap().unwrap().0.value().to_vec();
            index.insert(last.as_slice(), &b"bob"[..]).unwrap();
        }
        txn.commit().unwrap();
    }

    let db = ArborDb::open(&path).unwrap();
    let t = db.open_table("t").unwrap();
    let times = || {
        let r = t.read().unwrap();

        ["users/cid", "users/ann", "users/bob"].map(|path| r.times(path).unwrap().unwrap())
    };

    // Runs a query that is to fail, and tells which of the three it is an access of.
    let accessed = |fails: fn(IndexQuery<'_>) -> bool| {
        let before = times();
        sleep(Duration::from_millis(5));

        assert!(fails(t.read().unwrap().query("by_age")));
        db.flush_access_times().unwrap();

        let after = times();

        [0, 1, 2].map(|at| after[at].accessed() > before[at].accessed())
    };

    // `run` fails on `cid`, which is no user, once it has read it. The entries fail on the row of `bob`.
    assert_eq!(accessed(|query| query.run::<User>().is_err()), [true, false, false]);
    assert_eq!(accessed(|query| query.run_entries().is_err()), [true, true, false]);
}

#[cfg(feature = "permissions")]
#[test]
fn an_index_query_records_no_access_of_a_value_its_principal_may_not_read() {
    use arbordb::acl::{AclClass, Rights};

    let master = ArborDb::create_in_memory().unwrap().change_password("pw").unwrap();
    master.add_user("alice", "a", false).unwrap();

    let t = master.open_table("t").unwrap();
    let times = |path: &str| t.read().unwrap().times(path).unwrap().unwrap();

    index_by_age(&t, "users/*");
    {
        let w = t.write().unwrap();
        w.store("users/ann", &user(30)).unwrap();
        w.store("users/bob", &user(40)).unwrap();

        // `bob` is closed to everyone but its owner, the master.
        w.set_acl("users/bob", AclClass::Other, Rights::None).unwrap();
        w.commit().unwrap();
    }

    let alice = master.clone().with_authentication("alice", "a").unwrap();
    let by_alice = alice.open_table("t").unwrap();

    for (way, query) in queries() {
        let before = [times("users/ann"), times("users/bob")];
        sleep(Duration::from_millis(5));

        // Every entity of the index: the query skips `bob`, which `alice` may not read.
        assert_eq!(query(&by_alice, &[]), [user(30)], "{way}");
        alice.flush_access_times().unwrap();

        let [ann, bob] = [times("users/ann"), times("users/bob")];
        assert!(
            ann.accessed() > before[0].accessed(),
            "{way}: the query reads the value it returns"
        );
        assert_eq!(
            bob, before[1],
            "{way}: the query reads no value its principal may not read"
        );
    }
}

/// A way to copy the subtree at `tree/src` onto `tree/<dst>` in a table: the write transaction it runs through
/// commits before it returns.
type Cp = fn(&Table, &str);

/// Every way to copy a subtree, each beside its name: through a `WriteTxn`, and through a view rooted at `tree`.
fn copies() -> [(&'static str, Cp); 2] {
    [
        ("WriteTxn::cp", |table, dst| {
            let w = table.write().unwrap();
            w.cp("tree/src", format!("tree/{dst}")).unwrap();
            w.commit().unwrap();
        }),
        ("RootedWrite::cp", |table, dst| {
            let w = table.write().unwrap();
            w.rooted("tree").unwrap().cp("src", dst).unwrap();
            w.commit().unwrap();
        }),
    ]
}

#[test]
fn a_copy_records_an_access_of_each_file_and_directory_of_its_source() {
    let db = ArborDb::create_in_memory().unwrap();
    let t = db.open_table("t").unwrap();
    let times = |path: &str| t.read().unwrap().times(path).unwrap().unwrap();

    {
        let w = t.write().unwrap();
        w.store_value("tree/src/note", &leaf(1)).unwrap();
        w.store_value("tree/src/sub/deep", &leaf(2)).unwrap();
        w.store_value("tree/other", &leaf(3)).unwrap();
        w.commit().unwrap();
    }

    let source = ["tree/src", "tree/src/note", "tree/src/sub", "tree/src/sub/deep"];
    for (way, copy) in copies() {
        let before = source.map(times);
        let [tree, other] = [times("tree"), times("tree/other")];
        sleep(Duration::from_millis(5));

        // The copy lists each directory of its source, and reads the value of each file: its commit persists the reads.
        copy(&t, "copy");
        assert_eq!(
            t.read().unwrap().load_value("tree/copy/sub/deep").unwrap(),
            Some(leaf(2)),
            "{way}"
        );

        for (path, (before, after)) in source.iter().zip(before.into_iter().zip(source.map(times))) {
            assert_eq!(
                after.modified(),
                before.modified(),
                "{way}: the copy modifies nothing of `{path}`"
            );
            assert!(after.accessed() > before.accessed(), "{way}: the copy reads `{path}`");
        }

        // The copy walks through `tree`, and links the copy into it, but lists it no more than it reads `other`.
        assert_eq!(
            times("tree").accessed(),
            tree.accessed(),
            "{way}: the copy lists no directory above its source"
        );
        assert_eq!(
            times("tree/other"),
            other,
            "{way}: the copy reads nothing out of its source"
        );
    }
}

#[cfg(feature = "permissions")]
#[test]
fn a_copy_refused_midway_records_an_access_of_each_a_node_it_read_before_the_refusal() {
    use std::assert_matches;

    use arbordb::{
        acl::{AclClass, Rights},
        AdbError,
    };

    let master = ArborDb::create_in_memory().unwrap().change_password("pw").unwrap();
    master.add_user("alice", "a", false).unwrap();

    let t = master.open_table("t").unwrap();
    let times = |path: &str| t.read().unwrap().times(path).unwrap().unwrap();

    {
        let w = t.write().unwrap();
        w.store_value("src/a", &leaf(1)).unwrap();
        w.store_value("src/hidden", &leaf(2)).unwrap();
        w.store_value("src/z", &leaf(3)).unwrap();

        // `hidden` is closed to everyone but its owner, the master.
        w.set_acl("src/hidden", AclClass::Other, Rights::None).unwrap();
        w.commit().unwrap();
    }

    let alice = master.clone().with_authentication("alice", "a").unwrap();
    let by_alice = alice.open_table("t").unwrap();

    let paths = ["src", "src/a", "src/hidden", "src/z"];
    let before = paths.map(times);
    sleep(Duration::from_millis(5));

    // The copy lists `src`, then copies its files in name order: it reads `a`, then stops at `hidden`,
    // which `alice` may not read, before it reaches `z`. Its transaction goes on, and commits.
    {
        let w = by_alice.write().unwrap();
        assert_matches!(w.cp("src", "dst"), Err(AdbError::PermissionDenied(_)));
        w.commit().unwrap();
    }

    let [src, a, hidden, z] = paths.map(times);
    assert!(src.accessed() > before[0].accessed(), "the copy lists `src`");
    assert!(
        a.accessed() > before[1].accessed(),
        "the copy reads `a` before the refusal"
    );
    assert_eq!(hidden, before[2], "the copy reads no a-node its principal may not read");
    assert_eq!(z, before[3], "the copy reads no a-node past the refusal");
}
