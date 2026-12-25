//! A read ends with a value or an error, never with the process, whatever the bytes that the file holds:
//! [`AdbError::Corrupt`] stands for those that cannot be decoded.
//!
//! An ordinary open checks none of them, and a file may come from anyone.
//! Each test puts in an entry, through redb alone, what a failing disk, or whoever made the file, may have put there:
//!
//! - a value whose offsets lead back to the vnode that holds them, or many of them to the same one;
//! - a count that the bytes after it have no room for;
//! - a value nested deeper than a stack goes, which a store refuses in turn;
//! - directories that make no tree: one that holds itself, or many names that lead to the same one.
//!
//! A read that trusted them would overflow the stack, ask for more memory than there is, or never end.

use arbordb::{
    data::{Map, MapMut, Scalar, Seq, SeqMut},
    export::{JsonExporter, YamlExporter},
    index::{IndexColumn, IndexDef, Nulls},
    path::VPath,
    txn::WriteTxn,
    AdbError,
    AdbResult,
    ArborDb,
    Table,
    Value,
};

use redb::{Database, ReadableDatabase, ReadableTable, TableDefinition};
use tempfile::TempDir;

use std::{assert_matches, collections::BTreeMap, fmt::Debug, mem::ManuallyDrop, path::PathBuf, thread};

/// The table `t`: the entry of each a-node, by its key.
/// An entry is a byte that tells a directory (0) from a file (1), then what the one holds, or the value of the other.
const DATA: TableDefinition<u128, &'static [u8]> = TableDefinition::new("t");

/// The records of the whole database.
const METADATA: TableDefinition<&'static str, &'static [u8]> = TableDefinition::new("$metadata");

/// The key of the root directory.
const ROOT: u128 = 0;

/// The bytes of a value, laid out vnode by vnode as a store does, but for where the offsets lead.
struct Blob(Vec<u8>);

impl Blob {
    /// The header alone: the version of the format, then the offset of the root, still to tell.
    fn new() -> Self {
        Self(vec![1, 0, 0, 0, 0])
    }

    /// The offset of what comes next.
    fn next(&self) -> u32 {
        self.0.len() as u32
    }

    fn u32(&mut self, n: usize) {
        self.0.extend((n as u32).to_be_bytes());
    }

    /// Bytes that no vnode holds, such as the name of a field, returning their offset.
    fn bytes(&mut self, bytes: &[u8]) -> u32 {
        let at = self.next();
        self.0.extend(bytes);

        at
    }

    fn text(&mut self, text: &str) -> u32 {
        let at = self.bytes(&[0, 14]);
        self.u32(text.len());
        self.0.extend(text.as_bytes());

        at
    }

    /// A list of what stands at `elements`.
    fn list(&mut self, elements: &[u32]) -> u32 {
        let at = self.bytes(&[1]);
        self.u32(elements.len());
        for element in elements {
            self.u32(*element as usize);
        }

        at
    }

    /// An object of `fields`: the offset and the length of the name of each, and the offset of its vnode.
    fn object(&mut self, fields: &[(u32, usize, u32)]) -> u32 {
        let at = self.bytes(&[2]);
        self.u32(fields.len());
        for (name, len, vnode) in fields {
            self.u32(*name as usize);
            self.u32(*len);
            self.u32(*vnode as usize);
        }

        at
    }

    /// The blob, whose root is at `root`.
    fn rooted_at(mut self, root: u32) -> Vec<u8> {
        self.0[1..5].copy_from_slice(&root.to_be_bytes());

        self.0
    }
}

/// The entry of the file that holds the value of `blob`.
fn file(blob: &[u8]) -> Vec<u8> {
    [&[1], blob].concat()
}

/// The entry of a directory of `children`, each a name and a key, by name.
fn directory(children: &[(&str, u128)]) -> Vec<u8> {
    let mut entry = vec![0];
    entry.extend((children.len() as u32).to_be_bytes());

    let mut name_at = 4 + 24 * children.len() as u32;
    for (name, akey) in children {
        entry.extend(name_at.to_be_bytes());
        entry.extend((name.len() as u32).to_be_bytes());
        entry.extend(akey.to_be_bytes());
        name_at += name.len() as u32;
    }

    for (name, _) in children {
        entry.extend(name.as_bytes());
    }

    entry
}

/// The key of the first child of a directory, from its entry.
fn first_child(entry: &[u8]) -> u128 {
    u128::from_be_bytes(entry[13..29].try_into().unwrap())
}

/// A database in a file of its own, which a test alters while no one has it open.
struct Stored {
    /// The path of the file.
    path: PathBuf,
    /// Its folder, removed with it.
    _dir: TempDir,
}

impl Stored {
    /// A database that `store` fills.
    fn new(store: impl FnOnce(&ArborDb)) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("db.redb");
        store(&ArborDb::create(&path).unwrap());

        Self {
            path,
            _dir: dir,
        }
    }

    /// A database whose table `t` holds a value at each of `paths`.
    fn holding(paths: &[&str]) -> Self {
        Self::new(|db| {
            let w = db.open_table("t").unwrap().write().unwrap();
            for path in paths {
                w.store_value(*path, &Value::Leaf(Scalar::Null)).unwrap();
            }

            w.commit().unwrap();
        })
    }

    /// A database whose table `t` holds at `v` the value of `blob`.
    fn of(blob: &[u8]) -> Self {
        let stored = Self::holding(&["v"]);
        let v = first_child(&stored.entries()[&ROOT]);
        stored.put([(v, file(blob))]);

        stored
    }

    fn table(&self) -> Table {
        ArborDb::open(&self.path).unwrap().open_table("t").unwrap()
    }

    /// Every entry of the table `t`.
    fn entries(&self) -> BTreeMap<u128, Vec<u8>> {
        let db = Database::open(&self.path).unwrap();
        let table = db.begin_read().unwrap().open_table(DATA).unwrap();
        let entries = table.iter().unwrap().map(|entry| entry.unwrap());

        entries
            .map(|(akey, entry)| (akey.value(), entry.value().to_vec()))
            .collect()
    }

    /// Puts `entries` in the table `t`, each in place of the one that has its key.
    fn put(&self, entries: impl IntoIterator<Item = (u128, Vec<u8>)>) {
        let db = Database::open(&self.path).unwrap();
        let txn = db.begin_write().unwrap();
        {
            let mut table = txn.open_table(DATA).unwrap();
            for (akey, entry) in entries {
                table.insert(akey, entry.as_slice()).unwrap();
            }
        }

        txn.commit().unwrap();
    }

    /// Has the record `key` of the database announce more than its bytes have room for,
    /// by the count that `at` finds in it.
    fn overcount(&self, key: &str, at: impl FnOnce(&[u8]) -> usize) {
        let db = Database::open(&self.path).unwrap();
        let txn = db.begin_write().unwrap();
        {
            let mut table = txn.open_table(METADATA).unwrap();
            let mut record = table.get(key).unwrap().unwrap().value().to_vec();

            let at = at(&record);
            record[at] ^= 0x80;
            table.insert(key, record.as_slice()).unwrap();
        }

        txn.commit().unwrap();
    }
}

#[track_caller]
fn assert_corrupt<T: Debug>(what: &str, result: AdbResult<T>) {
    assert_matches!(result, Err(AdbError::Corrupt(_)), "{what}");
}

/// What a test does on a table.
type Operation = fn(&Table) -> AdbResult<()>;

/// A text, or a list or a map of them, whose `load` goes down into the value.
#[cfg(feature = "derive")]
#[derive(arbordb::AData, Debug, PartialEq)]
#[arbor(untagged)]
enum Nested {
    Text(String),
    List(Vec<Nested>),
    Map(BTreeMap<String, Nested>),
}

/// A struct around such a value.
#[cfg(feature = "derive")]
#[derive(arbordb::AData, Debug, PartialEq)]
struct Holder {
    value: Nested,
}

/// Each read of the whole value at `v`, whatever its kind.
const WHOLE_READS: &[(&str, Operation)] = &[
    ("load_value", |table| table.read()?.load_value("v").map(drop)),
    ("load_value in a write", |table| {
        table.write()?.load_value("v").map(drop)
    }),
    ("export_to_json", |table| {
        table.read()?.export_to_json("v", None).map(drop)
    }),
    ("export_to_yaml", |table| table.read()?.export_to_yaml("v").map(drop)),
    #[cfg(feature = "derive")]
    ("load", |table| table.read()?.load::<Nested>("v").map(drop)),
    #[cfg(feature = "serde")]
    ("load_serde_value", |table| {
        table.read()?.load_serde_value::<Value>("v").map(drop)
    }),
];

/// Each read of the whole value at `v`, a list of texts, and a write that decodes it.
const LIST_READS: &[(&str, Operation)] = &[
    ("load of a list", |table| {
        table.read()?.load::<Vec<String>>("v").map(drop)
    }),
    ("each element", |table| {
        let list: Seq<'_, String> = table.read()?.fetch("v")?.unwrap();

        each_text(list.len()?, |index| list.get(index)?.unwrap().get())
    }),
    ("each element, in a write", |table| {
        let w = table.write()?;
        let list: SeqMut<'_, String> = w.fetch_mut("v")?.unwrap();

        each_text(list.len()?, |index| list.get(index)?.unwrap().get())
    }),
    ("push", |table| {
        let w = table.write()?;
        let list: SeqMut<'_, String> = w.fetch_mut("v")?.unwrap();

        list.push(&String::from("cd"))
    }),
];

/// Each read of the whole value at `v`, an object of texts, and a write that decodes it.
const OBJECT_READS: &[(&str, Operation)] = &[
    ("load of a map", |table| {
        table.read()?.load::<BTreeMap<String, String>>("v").map(drop)
    }),
    ("keys", |table| {
        let map: Map<'_, String> = table.read()?.fetch("v")?.unwrap();

        map.keys().map(drop)
    }),
    ("keys, in a write", |table| {
        let w = table.write()?;
        let map: MapMut<'_, String> = w.fetch_mut("v")?.unwrap();

        map.keys().map(drop)
    }),
    ("insert", |table| {
        let w = table.write()?;
        let map: MapMut<'_, String> = w.fetch_mut("v")?.unwrap();

        map.insert("other", &String::from("cd"))
    }),
];

/// Reads each of `len` texts through `read`.
fn each_text(len: usize, read: impl Fn(usize) -> AdbResult<String>) -> AdbResult<()> {
    (0..len).try_for_each(|index| read(index).map(drop))
}

/// Asserts that each of `reads` finds `blob`, the value at `v`, corrupted.
#[track_caller]
fn assert_unreadable(what: &str, blob: &[u8], reads: &[&[(&str, Operation)]]) {
    let stored = Stored::of(blob);
    let table = stored.table();

    for (name, read) in reads.concat() {
        assert_corrupt(&format!("{name} of {what}"), read(&table));
    }
}

#[test]
fn a_value_that_holds_itself_is_corrupt() {
    // A list whose element is itself.
    let mut blob = Blob::new();
    let list = blob.next();
    blob.list(&[list]);

    let blob = blob.rooted_at(list);
    assert_unreadable("a list in itself", &blob, &[WHOLE_READS, LIST_READS]);

    let stored = Stored::of(&blob);
    assert_corrupt("one step down", stored.table().read().unwrap().get("v", "[0]"));

    // An object whose field is a list, whose element is the object:
    // the list stands before the object, as it would in a sound value.
    let mut blob = Blob::new();
    let list = blob.next();
    blob.list(&[list + 10]);
    let name = blob.bytes(b"k");
    let object = blob.object(&[(name, 1, list)]);
    assert_eq!(object, list + 10);

    assert_unreadable("an object in itself", &blob.rooted_at(object), &[WHOLE_READS]);
}

#[test]
fn a_query_that_an_index_leads_to_a_corrupted_value_is_corrupt() {
    let stored = Stored::new(|db| {
        let table = db.open_table("t").unwrap();
        table.create_index(&index("*", false)).unwrap();
        within(&table, |w| w.store_value("v", &nested(1))).unwrap();
    });

    // The value was sound when it was indexed. It is now a list whose element is itself.
    let v = first_child(&stored.entries()[&ROOT]);
    let mut blob = Blob::new();
    let list = blob.next();
    blob.list(&[list]);
    stored.put([(v, file(&blob.rooted_at(list)))]);

    let table = stored.table();
    let query = || table.read().unwrap().query("by_x").run::<Vec<String>>();
    assert_corrupt("query", query());

    // A list has no field `x`: it goes, and its entry in the index with it.
    within(&table, |w| w.rm("v").map(drop)).unwrap();
    assert!(query().unwrap().is_empty());
}

#[test]
fn a_value_whose_indexed_column_is_corrupted_stays_until_its_index_is_deleted() {
    let stored = Stored::new(|db| {
        let table = db.open_table("t").unwrap();
        table.create_index(&index("*", false)).unwrap();
        within(&table, |w| w.store_value("v", &nested(1))).unwrap();
    });

    // An object whose field `x` leads nowhere: nothing tells which entry the index holds for it.
    let v = first_child(&stored.entries()[&ROOT]);
    let mut blob = Blob::new();
    let name = blob.bytes(b"x");
    let object = blob.object(&[(name, 1, u32::MAX)]);
    stored.put([(v, file(&blob.rooted_at(object)))]);

    let table = stored.table();
    assert_corrupt("store", within(&table, |w| w.store_value("v", &nested(1))));
    assert_corrupt("rm", within(&table, |w| w.rm("v").map(drop)));

    assert!(table.delete_index("by_x").unwrap());
    within(&table, |w| w.rm("v").map(drop)).unwrap();
    assert!(!table.read().unwrap().exists("v").unwrap());
}

#[test]
fn an_offset_that_leads_out_of_the_value_is_corrupt() {
    for off in [1_000, u32::MAX] {
        let mut blob = Blob::new();
        let list = blob.list(&[off]);
        assert_unreadable("a list", &blob.rooted_at(list), &[WHOLE_READS, LIST_READS]);

        let mut blob = Blob::new();
        let name = blob.bytes(b"k");
        let object = blob.object(&[(name, 1, off)]);
        assert_unreadable("an object", &blob.rooted_at(object), &[WHOLE_READS]);

        // The root itself.
        let mut blob = Blob::new();
        blob.text("ab");
        assert_unreadable(
            "nothing",
            &blob.rooted_at(off),
            &[WHOLE_READS, LIST_READS, OBJECT_READS],
        );
    }
}

#[test]
fn a_count_that_the_bytes_have_no_room_for_is_corrupt() {
    // One more entry than there is, or more than any memory holds.
    for count in [2, 1 << 31, u32::MAX] {
        let mut blob = Blob::new();
        let text = blob.text("ab");
        let list = blob.list(&[text]);
        let mut blob = blob.rooted_at(list);
        blob[list as usize + 1..][..4].copy_from_slice(&count.to_be_bytes());
        assert_unreadable("a list", &blob, &[WHOLE_READS, LIST_READS]);

        let mut blob = Blob::new();
        let text = blob.text("ab");
        let name = blob.bytes(b"k");
        let object = blob.object(&[(name, 1, text)]);
        let mut blob = blob.rooted_at(object);
        blob[object as usize + 1..][..4].copy_from_slice(&count.to_be_bytes());
        assert_unreadable("an object", &blob, &[WHOLE_READS, OBJECT_READS]);

        // The children of a directory.
        let stored = Stored::holding(&["d/v"]);
        let d = first_child(&stored.entries()[&ROOT]);
        let mut entry = stored.entries()[&d].clone();
        entry[1..5].copy_from_slice(&count.to_be_bytes());
        stored.put([(d, entry)]);

        let table = stored.table();
        assert_corrupt("ls", table.read().unwrap().ls("d"));
        assert_corrupt("load", table.read().unwrap().load_value("d/v"));
        assert_corrupt("rm", table.write().unwrap().rm("d"));
        assert_corrupt(
            "store",
            table.write().unwrap().store_value("d/w", &Value::new_empty_list()),
        );
    }
}

#[test]
fn a_vnode_that_many_offsets_lead_to_is_read_once() {
    // Ten lists, each of which holds the next one ten times over: ten billion texts, for about 500 bytes.
    let mut blob = Blob::new();
    let mut root = blob.text("ab");
    for _ in 0..10 {
        root = blob.list(&[root; 10]);
    }

    assert_unreadable("lists of one list", &blob.rooted_at(root), &[WHOLE_READS]);

    // The same text ten thousand times: 640 MiB of them.
    let mut blob = Blob::new();
    let text = blob.text(&"x".repeat(64 << 10));
    let list = blob.list(&[text; 10_000]);
    assert_unreadable("a list of one text", &blob.rooted_at(list), &[WHOLE_READS, LIST_READS]);

    // An object whose fields all have the bytes of one name.
    let mut blob = Blob::new();
    let text = blob.text("ab");
    let name = blob.bytes("x".repeat(64 << 10).as_bytes());
    let object = blob.object(&[(name, 64 << 10, text); 10_000]);
    assert_unreadable(
        "an object of one name",
        &blob.rooted_at(object),
        &[WHOLE_READS, OBJECT_READS],
    );

    // A list of one object, whose names are read again at each element.
    let mut blob = Blob::new();
    let text = blob.text("ab");
    let name = blob.bytes("x".repeat(64 << 10).as_bytes());
    let object = blob.object(&[(name, 64 << 10, text)]);
    let list = blob.list(&[object; 10_000]);

    let stored = Stored::of(&blob.rooted_at(list));
    let maps = stored
        .table()
        .read()
        .unwrap()
        .load::<Vec<BTreeMap<String, String>>>("v");
    assert_corrupt("a list of one map", maps);
}

#[test]
fn an_accessor_reads_a_sound_value_any_number_of_times() {
    let table = ArborDb::create_in_memory().unwrap().open_table("t").unwrap();
    let w = table.write().unwrap();
    w.store("v", &vec![String::from("ab"), String::from("cd")]).unwrap();

    // Far more bytes than the value has, all together, so that it is checked on the way.
    {
        let list: SeqMut<'_, String> = w.fetch_mut("v").unwrap().unwrap();
        for _ in 0..20_000 {
            assert_eq!(list.get(1).unwrap().unwrap().get().unwrap(), "cd");
        }
    }

    w.commit().unwrap();

    let list: Seq<'_, String> = table.read().unwrap().fetch("v").unwrap().unwrap();
    for _ in 0..20_000 {
        assert_eq!(list.get(1).unwrap().unwrap().get().unwrap(), "cd");
    }
}

/// `depth` lists, one in the other, around a text, which so stands `depth` steps below the root.
fn nested(depth: usize) -> Value {
    (0..depth).fold(Value::Leaf(Scalar::Str(String::from("ab"))), |value, _| {
        Value::List(vec![value])
    })
}

/// The path of what stands `depth` steps below the root of such lists.
fn steps(depth: usize) -> String {
    "[0]".repeat(depth)
}

#[track_caller]
fn assert_too_deep<T: Debug>(what: &str, result: AdbResult<T>) {
    match result {
        Err(AdbError::CannotAccess(message)) if message.contains("128 steps") => {}
        other => panic!("{what}: {other:?}"),
    }
}

#[test]
fn a_store_takes_a_value_as_deep_as_a_read_goes_and_no_deeper() {
    let table = ArborDb::create_in_memory().unwrap().open_table("t").unwrap();
    let w = table.write().unwrap();

    w.store_value("v", &nested(128)).unwrap();
    assert_eq!(w.load_value("v").unwrap(), Some(nested(128)));
    assert_eq!(w.get("v", steps(128)).unwrap(), Some(Scalar::Str(String::from("ab"))));

    // One step more is refused, wherever the value comes from, and the one in its place stays.
    assert_too_deep("store_value", w.store_value("v", &nested(129)));

    let objects = (0..129).fold(Value::new_empty_list(), |value, _| {
        Value::Node(BTreeMap::from([(String::from("k"), value)]))
    });

    assert_too_deep("store_value of objects", w.store_value("v", &objects));

    // Nor does a store go down one that no stack would hold, whose drop here would overflow this one.
    let deep = ManuallyDrop::new(nested(100_000));
    assert_too_deep("store_value of a deep one", w.store_value("v", &deep));

    #[cfg(feature = "serde")]
    {
        w.store_serde_value("s", &nested(128)).unwrap();
        assert_eq!(w.load_serde_value::<Value>("s").unwrap(), Some(nested(128)));
        assert_too_deep("store_serde_value", w.store_serde_value("v", &nested(129)));
        assert_too_deep("from_serde_value", Value::from_serde_value(&nested(129)));
        assert_too_deep("to_serde_value", nested(129).to_serde_value::<Value>());
    }

    #[cfg(feature = "derive")]
    {
        let typed = |depth| (0..depth).fold(Nested::Text(String::from("ab")), |value, _| Nested::List(vec![value]));

        w.store("n", &typed(128)).unwrap();
        assert_eq!(w.load::<Nested>("n").unwrap(), Some(typed(128)));
        assert_too_deep("store", w.store("v", &typed(129)));

        // A list, a map or a struct around it takes one step of the depth.
        let named = |value| BTreeMap::from([(String::from("k"), value)]);
        let held = |value| Holder {
            value,
        };

        w.store("n", &vec![typed(127)]).unwrap();
        assert_too_deep("store of a list", w.store("v", &vec![typed(128)]));
        w.store("n", &named(typed(127))).unwrap();
        assert_too_deep("store of a map", w.store("v", &named(typed(128))));
        w.store("n", &held(typed(127))).unwrap();
        assert_too_deep("store of a struct", w.store("v", &held(typed(128))));
        assert_eq!(w.load::<Holder>("n").unwrap(), Some(held(typed(127))));

        // Through an accessor, the value counts from the root of the one that holds it.
        w.store("l", &vec![typed(127)]).unwrap();
        let list: SeqMut<'_, Nested> = w.fetch_mut("l").unwrap().unwrap();
        list.push(&typed(127)).unwrap();
        assert_too_deep("push", list.push(&typed(128)));
        assert_eq!(list.len().unwrap(), 2);
    }

    assert_eq!(w.load_value("v").unwrap(), Some(nested(128)));
}

#[test]
fn a_value_that_a_stack_would_not_hold_is_corrupt_past_the_depth_of_a_read() {
    // A store of ArborDb 1.0.0 went as deep as the stack of its thread, which may have been larger than any here.
    for depth in [129, 100_000] {
        let mut blob = Blob::new();
        let mut root = blob.text("ab");
        for _ in 0..depth {
            root = blob.list(&[root]);
        }

        let blob = blob.rooted_at(root);
        assert_unreadable("lists in lists", &blob, &[WHOLE_READS]);

        // Down to there, it is read a step at a time, and it moves, and goes, as a whole.
        let stored = Stored::of(&blob);
        let table = stored.table();
        let w = table.write().unwrap();

        assert_eq!(w.get("v", steps(128)).unwrap(), None);
        assert_corrupt("get", w.get("v", steps(129)));

        w.cp("v", "copy").unwrap();
        w.mv("copy", "moved").unwrap();
        assert!(w.rm("v").unwrap());
        w.store_value("moved", &nested(1)).unwrap();
        assert_eq!(w.load_value("moved").unwrap(), Some(nested(1)));
    }
}

/// Reads and writes a tree for each bit of an entry, where that bit is flipped, in a database that has an index or
/// none: the entry of a file, then that of the directory that holds it.
fn assert_every_read_ends(index: Option<IndexDef>) {
    // `{ "k": ["ab", {}, null], "x": 1 }`, at `v` in a directory that holds an empty one as well, `e`.
    let mut blob = Blob::new();
    let elements = [blob.text("ab"), blob.object(&[]), blob.bytes(&[0, 0])];
    let list = blob.list(&elements);
    let number = blob.bytes(&[0, 7, 1]);
    let names = blob.bytes(b"kx");
    let object = blob.object(&[(names, 1, list), (names + 1, 1, number)]);
    let value = file(&blob.rooted_at(object));

    // The entries of the `n`th tree, with the bit `flip` of one of them flipped.
    let tree = |n: u128, (altered, bit): (usize, usize)| {
        let akeys = [(n << 8) + 1, n << 8, (n << 8) + 2];
        let mut entries = [
            value.clone(),
            directory(&[("e", akeys[2]), ("v", akeys[0])]),
            directory(&[]),
        ];
        entries[altered][bit / 8] ^= 1 << (bit % 8);

        akeys.into_iter().zip(entries)
    };

    let directory_len = directory(&[("e", 0), ("v", 0)]).len();
    let flips: Vec<(usize, usize)> = [value.len(), directory_len]
        .into_iter()
        .enumerate()
        .flat_map(|(altered, len)| (0..len * 8).map(move |bit| (altered, bit)))
        .collect();

    let names: Vec<String> = (0..flips.len()).map(|n| format!("{n:05}")).collect();
    let trees: Vec<(&str, u128)> = names.iter().map(String::as_str).zip((1..).map(|n| n << 8)).collect();

    let stored = Stored::new(|db| {
        let table = db.open_table("t").unwrap();
        within(&table, |w| w.store_value("v", &nested(1))).unwrap();

        if let Some(index) = &index {
            table.create_index(index).unwrap();
        }
    });

    stored.put([(ROOT, directory(&trees))]);
    stored.put((1..).zip(flips).flat_map(|(n, flip)| tree(n, flip)));

    let table = stored.table();
    for name in &names {
        let at = format!("{name}/v");

        // A value or an error, whichever it is.
        let r = table.read().unwrap();
        let _ = r.ls(name.as_str());
        let _ = r.kind(at.as_str());
        let _ = r.load_value(at.as_str());
        let _ = r.load::<BTreeMap<String, Vec<String>>>(at.as_str());
        let _ = r.get(at.as_str(), "k[1]");
        let _ = r.export_to_json(at.as_str(), None);
        #[cfg(feature = "serde")]
        let _ = r.load_serde_value::<BTreeMap<String, Option<Vec<String>>>>(at.as_str());
        #[cfg(feature = "serde")]
        let _ = r.load_serde_value::<Value>(at.as_str());

        let w = table.write().unwrap();
        if let Ok(Some(map)) = w.fetch_mut::<MapMut<'_, i64>>(at.as_str()) {
            let _ = map.keys();
            let _ = map.insert("m", &1);
        }

        // The transaction is dropped, not committed: each tree is left as it is, and the test waits for no disk.
        let _ = w.cp(name.as_str(), "copy");
        let _ = w.store_value(at.as_str(), &nested(1));
        let _ = w.rm(name.as_str());
    }
}

#[test]
fn every_read_ends_whichever_bit_of_an_entry_flips() {
    assert_every_read_ends(None);
}

#[test]
fn every_read_ends_whichever_bit_of_an_indexed_entry_flips() {
    assert_every_read_ends(Some(index("*/*", false)));
}

/// Runs `edit` in a transaction of `table`, and commits it, whether `edit` failed or not.
fn within(table: &Table, edit: impl FnOnce(&WriteTxn) -> AdbResult<()>) -> AdbResult<()> {
    let w = table.write()?;
    let edited = edit(&w);
    w.commit()?;

    edited
}

/// An index on the field `x` of the values that `pattern` selects.
fn index(pattern: &str, unique: bool) -> IndexDef {
    let x = IndexColumn::asc(VPath::parse("x").unwrap());

    IndexDef::new(String::from("by_x"), String::from(pattern), vec![x], unique)
}

#[test]
fn directories_that_make_no_tree_are_corrupt() {
    // What goes down the whole of the directory `a`.
    let walks: [(&str, Operation); 5] = [
        ("rm", |table| within(table, |w| w.rm("a").map(drop))),
        ("cp", |table| within(table, |w| w.cp("a", "c"))),
        ("mv over it", |table| within(table, |w| w.mv("v", "a"))),
        ("store over it", |table| {
            within(table, |w| w.store_value("a", &Value::new_empty_list()))
        }),
        ("create_index", |table| {
            table.create_index(&index("a/*/*/*/*/*/*/*/*/*/*/*/*", false)).map(drop)
        }),
    ];

    // The keys of `a`, of `a/b`, and of the file `a/b/f`, and the entries that make no tree of them.
    type Alter = fn(u128, u128, u128) -> Vec<(u128, Vec<u8>)>;

    let shapes: [(&str, Alter); 4] = [
        ("a directory in itself", |a, _, _| vec![(a, directory(&[("b", a)]))]),
        ("a directory in the one that it holds", |a, b, _| {
            vec![(b, directory(&[("f", a)]))]
        }),
        ("the root in a directory", |_, b, _| {
            vec![(b, directory(&[("f", ROOT)]))]
        }),
        // Ten directories, each of which holds the next one ten times over: ten billion files.
        ("a directory that ten names lead to", |_, b, f| {
            let names = ["0", "1", "2", "3", "4", "5", "6", "7", "8", "9"];
            let ten_times = |akey| directory(&names.map(|name| (name, akey)));

            let mut entries = vec![(b, ten_times(1))];
            entries.extend((1..10).map(|n| (n, ten_times(n + 1))));
            entries.push((10, ten_times(f)));

            entries
        }),
    ];

    for (what, alter) in shapes {
        let stored = Stored::holding(&["a/b/f", "v"]);
        let entries = stored.entries();
        let a = first_child(&entries[&ROOT]);
        let b = first_child(&entries[&a]);
        let f = first_child(&entries[&b]);
        stored.put(alter(a, b, f));

        let altered = stored.entries();
        let table = stored.table();
        for (name, walk) in walks {
            assert_corrupt(&format!("{name}, {what}"), walk(&table));
        }

        // A step at a time, it is read as it stands, and a walk that failed has changed nothing.
        assert_eq!(table.read().unwrap().ls("a").unwrap().len(), 1);

        drop(table);
        assert_eq!(stored.entries(), altered, "{what}");
    }
}

#[test]
fn a_directory_that_leads_to_nothing_is_not_copied_but_goes() {
    let stored = Stored::holding(&["a/f"]);
    let a = first_child(&stored.entries()[&ROOT]);
    stored.put([(a, directory(&[("f", 1)]))]);

    let table = stored.table();
    assert_corrupt("cp", within(&table, |w| w.cp("a", "c")));
    within(&table, |w| w.rm("a").map(drop)).unwrap();
    assert!(!table.read().unwrap().exists("a").unwrap());
}

/// Runs `test` on a stack that a call for each of a few thousand directories would overflow.
fn on_a_small_stack(test: impl FnOnce() + Send + 'static) {
    thread::Builder::new()
        .stack_size(256 << 10)
        .spawn(test)
        .unwrap()
        .join()
        .unwrap();
}

#[test]
fn no_depth_of_directories_ends_a_walk() {
    on_a_small_stack(|| {
        let table = ArborDb::create_in_memory().unwrap().open_table("t").unwrap();
        let deep = ["d"; 3_000].join("/");

        within(&table, |w| {
            w.store_value(format!("{deep}/v"), &Value::Node(BTreeMap::new()))?;
            w.store_value("other", &Value::new_empty_list())
        })
        .unwrap();

        // The pattern of the index goes as deep as the value that it selects.
        let pattern = ["*"; 3_001].join("/");
        table.create_index(&index(&pattern, false)).unwrap();

        within(&table, |w| w.cp("d", "copy")).unwrap();
        within(&table, |w| w.rm("copy").map(drop)).unwrap();
        within(&table, |w| w.mv("d", "moved")).unwrap();
        within(&table, |w| w.mv("other", "moved")).unwrap();
        assert_eq!(table.read().unwrap().ls("").unwrap().len(), 1);
    });
}

/// Where the last `needle` stands in `record`.
fn last(record: &[u8], needle: &[u8]) -> usize {
    record.windows(needle.len()).rposition(|bytes| bytes == needle).unwrap()
}

#[test]
fn a_count_that_a_record_has_no_room_for_is_corrupt() {
    // An index whose `Null`s are not distinct, which the database requires its reader to know.
    let definition = index("*", true).with_nulls(Nulls::NotDistinct);
    let indexed = || {
        Stored::new(|db| {
            let table = db.open_table("t").unwrap();
            table.create_index(&definition).unwrap();
            within(&table, |w| w.store_value("v", &nested(1))).unwrap();
        })
    };

    // The features that it requires.
    let stored = indexed();
    stored.overcount("requirements", |_| 0);
    assert_corrupt("open", ArborDb::open(&stored.path).map(drop));

    // The indexes of the database, past the next id to give, then the columns of the only one, before its path.
    let counts: [fn(&[u8]) -> usize; 2] = [|_| 4, |record| last(record, b"\x00\x00\x00\x01\x00\x00\x00\x01x")];
    for count in counts {
        let stored = indexed();
        stored.overcount("index_registry", count);

        let table = stored.table();
        assert_eq!(table.read().unwrap().load_value("v").unwrap(), Some(nested(1)));
        assert_corrupt("store", table.write().unwrap().store_value("w", &nested(1)));
    }
}

#[cfg(feature = "permissions")]
mod protected {
    use super::*;
    use std::path::Path;

    /// A database whose master user has the password `pw`, that `store` fills.
    fn protected(store: impl FnOnce(&ArborDb)) -> Stored {
        Stored::new(|db| store(&db.clone().change_password("pw").unwrap()))
    }

    fn authenticate(path: &Path) -> AdbResult<ArborDb> {
        ArborDb::open_with_authentication(path, "master", "pw")
    }

    #[test]
    fn a_count_that_the_record_of_the_users_has_no_room_for_is_corrupt() {
        // The users, past the next id to give, then the groups of the first one, past its id and its flag.
        let counts: [fn(&[u8]) -> usize; 2] = [|_| 4, |record| last(record, b"master") + 6 + 4 + 1];
        for count in counts {
            let stored = protected(|_| {});
            assert!(authenticate(&stored.path).is_ok());

            stored.overcount("users", count);
            assert_corrupt("open", authenticate(&stored.path).map(drop));
        }
    }

    #[test]
    fn no_depth_of_directories_ends_the_removal_of_a_user() {
        on_a_small_stack(|| {
            let db = ArborDb::create_in_memory().unwrap().change_password("pw").unwrap();
            db.add_user("alice", "secret", false).unwrap();

            // Down a directory that alice does not own, then down one that they do.
            let table = db.open_table("t").unwrap();
            let deep = ["d"; 1_000].join("/");
            within(&table, |w| {
                w.store_value(format!("{deep}/{deep}/v"), &nested(1))?;
                w.store_value(format!("{deep}/w"), &nested(1))?;
                w.chown(format!("{deep}/d"), "alice")
            })
            .unwrap();

            db.remove_user("alice").unwrap();

            let r = table.read().unwrap();
            assert!(r.exists(format!("{deep}/w")).unwrap());
            assert!(!r.exists(format!("{deep}/d")).unwrap());
        });
    }
}
