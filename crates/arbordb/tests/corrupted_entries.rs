//! A read ends with a value or an error, never with the process, whatever the bytes that the file holds:
//! [`AdbError::Corrupt`] stands for those that cannot be decoded.
//!
//! An ordinary open checks none of them, and a file may come from anyone.
//! Each test puts in an entry, through redb alone, what a failing disk, or whoever made the file, may have put there:
//!
//! - a value whose offsets lead back to the vnode that holds them, or many of them to the same one;
//! - a count that the bytes after it have no room for;
//! - a long name that more objects share than a store has them share;
//! - a value nested deeper than a stack goes, which is sound, and [`AdbError::TooDeep`] past the limit of the database;
//! - directories that make no tree: one that holds itself, or many names that lead to the same one.
//!
//! A read that trusted them would overflow the stack, ask for more memory than there is, or never end.
//! It does so whatever the limit that the application sets, or were there none:
//! what a store and a read of a sound value answer around it is told in `max_depth.rs`.
//!
//! A value is laid out in one of two versions, which its own bytes tell: a read takes either,
//! whatever the format of the database, and so each of these tests goes through both.

mod older_indexes;
mod raw_entries;

use std::{
    assert_matches,
    cmp::Reverse,
    collections::BTreeMap,
    fmt::Debug,
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, SocketAddrV4, SocketAddrV6},
    num::NonZero,
    ops::{Bound, RangeFrom},
    path::PathBuf,
    thread,
    time::{Duration, SystemTime},
};

use redb::{Database, ReadableTable, TableDefinition};
use tempfile::TempDir;

use arbordb::{
    data::{Array, Document, DocumentMut, Map, MapMut, Scalar, Seq, SeqMut, TaggedMut},
    export::{JsonExporter, YamlExporter},
    index::{IndexColumn, IndexDef, Nulls},
    path::{APath, VPath},
    txn::{IndexQuery, WriteTxn},
    AKey,
    AdbError,
    AdbResult,
    ArborDb,
    FKey,
    Table,
    Value,
};

use raw_entries::{directory, file, is_file, payload_at, RECORDS_PARENTS, ROOT};

/// The records of the whole database.
const METADATA: TableDefinition<&'static str, &'static [u8]> = TableDefinition::new("$metadata");

/// The rows of every index.
const INDEX: TableDefinition<&'static [u8], &'static [u8]> = TableDefinition::new("$index");

/// How deep a value may be nested in the database of an application that sets no limit, then in one that allows any.
const LIMITS: [u32; 2] = [128, u32::MAX];

/// The versions of the layout of a value.
const VERSIONS: [u8; 2] = [1, 2];

/// How many fields an object of version 2 has at most for its list of them to hold the print of each name.
const FEW: usize = 62;

/// The bytes of a value, laid out vnode by vnode as a store does, but for where the offsets lead.
///
/// In version 2, each number takes four bytes, for an offset to lead anywhere, where a store takes as few as it may.
struct Blob {
    /// The version of the layout.
    version: u8,
    /// What is laid out so far.
    written: Vec<u8>,
}

impl Blob {
    /// The header alone: the version of the layout, then the offset of the root, still to tell.
    fn new(version: u8) -> Self {
        Self {
            version,
            written: vec![version, 0, 0, 0, 0],
        }
    }

    /// The offset of what comes next.
    fn next(&self) -> u32 {
        self.written.len() as u32
    }

    fn u32(&mut self, n: usize) {
        self.written.extend((n as u32).to_be_bytes());
    }

    /// Bytes that no vnode holds, such as the name of a field, returning their offset.
    fn bytes(&mut self, bytes: &[u8]) -> u32 {
        let at = self.next();
        self.written.extend(bytes);

        at
    }

    /// A leaf: the tag of its scalar, which a byte of its own stands before, or a bit of that one, then `scalar`.
    fn leaf(&mut self, tag: u8, scalar: &[u8]) -> u32 {
        let at = match self.version {
            1 => self.bytes(&[0, tag]),
            _ => self.bytes(&[0x80 | tag]),
        };
        self.bytes(scalar);

        at
    }

    fn null(&mut self) -> u32 {
        self.leaf(0, &[])
    }

    fn text(&mut self, text: &str) -> u32 {
        // In version 2, the tag tells how many bytes the length takes: here, four.
        let tag = if self.version == 1 { 14 } else { 39 };
        let at = self.leaf(tag, &(text.len() as u32).to_be_bytes());
        self.bytes(text.as_bytes());

        at
    }

    /// A list of what stands at `elements`.
    fn list(&mut self, elements: &[u32]) -> u32 {
        let at = self.bytes(&[if self.version == 1 { 1 } else { 0x1F }]);
        self.u32(elements.len());
        for element in elements {
            self.child(at, *element);
        }

        at
    }

    /// Where the vnode at `child` stands, for the container at `holder`:
    /// its offset, or, in version 2, how far before the container.
    fn child(&mut self, holder: u32, child: u32) {
        let told = match self.version {
            1 => child,
            _ => holder.wrapping_sub(child),
        };

        self.u32(told as usize);
    }

    /// An object of `fields`: the offset and the length of the name of each, and the offset of its vnode.
    /// In version 2, where the length takes one byte, the list of its fields stands before it.
    fn object(&mut self, fields: &[(u32, usize, u32)]) -> u32 {
        if self.version > 1 {
            let names: Vec<(u32, usize)> = fields.iter().map(|(name, len, _)| (*name, *len)).collect();
            let vnodes: Vec<u32> = fields.iter().map(|(.., vnode)| *vnode).collect();
            let names = self.borrowed_names(&names);

            return self.sharing(names, &vnodes);
        }

        let at = self.bytes(&[2]);
        self.u32(fields.len());
        for (name, len, vnode) in fields {
            self.u32(*name as usize);
            self.u32(*len);
            self.child(at, *vnode);
        }

        at
    }

    /// A list of fields of version 2, whose names stand elsewhere, each at its offset, and of its length.
    fn borrowed_names(&mut self, names: &[(u32, usize)]) -> u32 {
        let at = if names.len() > FEW {
            let at = self.bytes(&[0x0F]);
            self.u32(names.len());

            at
        } else {
            let prints = names
                .iter()
                .map(|(name, len)| print(&self.written[*name as usize..][..*len]));

            self.bytes(&[&[0x07, names.len() as u8], &prints.collect::<Vec<_>>()[..]].concat())
        };

        for (_, len) in names {
            self.bytes(&[u8::try_from(*len).unwrap()]);
        }
        for (name, _) in names {
            self.u32(*name as usize);
        }

        at
    }

    /// A list of fields of version 2 of the single name `name`, which it holds itself.
    fn own_name(&mut self, name: &str) -> u32 {
        let at = self.bytes(&[0x03, 1, print(name.as_bytes())]);
        self.u32(name.len());
        self.bytes(name.as_bytes());

        at
    }

    /// An object of version 2, the list of whose fields stands at `names`, and their vnodes at `vnodes`.
    fn sharing(&mut self, names: u32, vnodes: &[u32]) -> u32 {
        let at = self.bytes(&[0x2F]);
        self.u32(names as usize);
        for vnode in vnodes {
            self.child(at, *vnode);
        }

        at
    }

    /// The blob, whose root is at `root`.
    fn rooted_at(mut self, root: u32) -> Vec<u8> {
        self.written[1..5].copy_from_slice(&root.to_be_bytes());

        self.written
    }
}

/// The byte that tells `name` from most others in a list of fields of version 2, which the stored values hold:
/// it is made of the first bytes of the name, of its last ones, and of its length.
fn print(name: &[u8]) -> u8 {
    let word = |bytes: &[u8]| {
        bytes
            .iter()
            .rev()
            .fold(0_u64, |word, byte| word << 8 | u64::from(*byte))
    };
    let (first, last) = match name.len() {
        0 => (0, 0),
        len @ 1..4 => (word(&[name[0], name[len / 2]]), word(&name[len - 1..])),
        len @ 4..8 => (word(&name[..4]), word(&name[len - 4..])),
        len => (word(&name[..8]), word(&name[len - 8..])),
    };
    let mixed = first ^ last.rotate_left(29) ^ name.len() as u64;

    mixed.wrapping_mul(0x9E37_79B9_7F4A_7C15).to_be_bytes()[0]
}

/// The key of the first child of a directory, from its entry.
fn first_child(entry: &[u8]) -> u128 {
    raw_entries::children(entry)[0].1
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
        stored.put([(v, file(ROOT, blob))]);

        stored
    }

    fn table(&self) -> Table {
        ArborDb::open(&self.path).unwrap().open_table("t").unwrap()
    }

    /// The table `t`, where the database takes a value `max` steps deep.
    fn table_within(&self, max: u32) -> Table {
        let db = ArborDb::builder().max_depth(max).open(&self.path).unwrap();

        db.open_table("t").unwrap()
    }

    /// Every entry of the table `t`.
    fn entries(&self) -> BTreeMap<u128, Vec<u8>> {
        raw_entries::entries(&self.path, "t")
    }

    /// Puts `entries` in the table `t`, each in place of the one that has its key.
    fn put(&self, entries: impl IntoIterator<Item = (u128, Vec<u8>)>) {
        raw_entries::put(&self.path, "t", entries);
    }

    /// Has `edit` alter the key and the value of the last row of the index of the table `t`, which most tests give one.
    fn edit_row(&self, edit: impl FnOnce(&mut Vec<u8>, &mut Vec<u8>)) {
        let db = Database::open(&self.path).unwrap();
        let txn = db.begin_write().unwrap();
        {
            let mut index = txn.open_table(INDEX).unwrap();
            let (mut key, mut value) = {
                let (key, value) = index.pop_last().unwrap().unwrap();

                (key.value().to_vec(), value.value().to_vec())
            };

            edit(&mut key, &mut value);
            index.insert(key.as_slice(), value.as_slice()).unwrap();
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

/// Each read of the whole value at `v`, whatever its kind.
const WHOLE_READS: &[(&str, Operation)] = &[
    ("load_value", |table| table.read()?.load_value("v").map(drop)),
    ("load_value in a write", |table| {
        table.write()?.load_value("v").map(drop)
    }),
    ("load of a dynamic value", |table| {
        table.read()?.load::<Value>("v").map(drop)
    }),
    ("follow", |table| {
        let r = table.read()?;
        let link: FKey = r.link("v")?.unwrap();

        r.follow(&link).map(drop)
    }),
    ("follow in a write", |table| {
        let w = table.write()?;
        let link: FKey = w.link("v")?.unwrap();

        w.follow(&link).map(drop)
    }),
    ("get of a document", |table| {
        let document: Document<'_> = table.read()?.fetch("v")?.unwrap();

        document.get().map(drop)
    }),
    ("get of a document, in a write", |table| {
        let w = table.write()?;
        let document: DocumentMut<'_> = w.fetch_mut("v")?.unwrap();

        document.get().map(drop)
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
    ("load of a list of dynamic values", |table| {
        table.read()?.load::<Vec<Value>>("v").map(drop)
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

/// A text, in a struct stored as a list.
#[cfg(feature = "derive")]
#[derive(arbordb::AData, Debug)]
#[arbor(positional)]
struct Listed {
    text: String,
}

/// Each read of the value at `v`, a list of one text, by a type that tells how many elements its list holds.
const ARRAY_READS: &[(&str, Operation)] = &[
    ("load of an array", |table| {
        table.read()?.load::<[String; 1]>("v").map(drop)
    }),
    ("load of a tuple", |table| {
        table.read()?.load::<(String,)>("v").map(drop)
    }),
    #[cfg(feature = "derive")]
    ("load of a positional struct", |table| {
        table.read()?.load::<Listed>("v").map(drop)
    }),
];

/// A read of the only element of the value at `v`, which asks nothing of the list that holds it.
const ELEMENT_READ: &[(&str, Operation)] = &[("element of an array", |table| {
    let array: Array<'_, String, 1> = table.read()?.fetch("v")?.unwrap();
    let [text] = array.elements();

    text.get().map(drop)
})];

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

/// Asserts that each of `reads` finds `blob`, the value at `v`, corrupted, whatever the limit of its depth.
#[track_caller]
fn assert_unreadable(what: &str, blob: &[u8], reads: &[&[(&str, Operation)]]) {
    let stored = Stored::of(blob);

    for max in LIMITS {
        let table = stored.table_within(max);

        for (name, read) in reads.concat() {
            assert_corrupt(&format!("{name} of {what}, within {max} steps"), read(&table));
        }
    }
}

#[test]
fn a_value_that_holds_itself_is_corrupt() {
    // How far past the list the object of the second value stands: past the name, and the list of its fields.
    for (version, past) in VERSIONS.into_iter().zip([10, 18]) {
        // A list whose element is itself.
        let mut blob = Blob::new(version);
        let list = blob.next();
        blob.list(&[list]);

        let blob = blob.rooted_at(list);
        assert_unreadable(
            "a list in itself",
            &blob,
            &[WHOLE_READS, LIST_READS, ARRAY_READS, ELEMENT_READ],
        );

        let stored = Stored::of(&blob);
        assert_corrupt("one step down", stored.table().read().unwrap().get("v", "[0]"));

        // An object whose field is a list, whose element is the object:
        // the list stands before the object, as it would in a sound value.
        let mut blob = Blob::new(version);
        let list = blob.next();
        blob.list(&[list + past]);
        let name = blob.bytes(b"k");
        let object = blob.object(&[(name, 1, list)]);
        assert_eq!(object, list + past);

        assert_unreadable("an object in itself", &blob.rooted_at(object), &[WHOLE_READS]);
    }
}

#[test]
fn a_query_that_an_index_leads_to_a_corrupted_value_is_corrupt() {
    VERSIONS.into_iter().for_each(assert_query_is_corrupt);
}

/// Asserts that a query that loads a corrupted value, laid out in `version`, fails, and that no other does.
#[track_caller]
fn assert_query_is_corrupt(version: u8) {
    let stored = Stored::new(|db| {
        let table = db.open_table("t").unwrap();
        table.create_index(&index("*", false)).unwrap();
        within(&table, |w| w.store_value("v", &nested(1))).unwrap();
    });

    // The value was sound when it was indexed. It is now a list whose element is itself.
    let v = first_child(&stored.entries()[&ROOT]);
    let mut blob = Blob::new(version);
    let list = blob.next();
    blob.list(&[list]);
    stored.put([(v, file(ROOT, &blob.rooted_at(list)))]);

    let table = stored.table();
    let query = || table.read().unwrap().query("by_x").run::<Vec<String>>();
    assert_corrupt("query", query());

    // The queries that load no value answer from the index, and find where it is.
    let r = table.read().unwrap();
    let key = AKey::from(v);
    let path = APath::parse("v").unwrap();
    assert_eq!(r.query("by_x").run_keys().unwrap(), [key]);
    assert_eq!(r.query("by_x").run_paths().unwrap(), std::slice::from_ref(&path));
    assert_eq!(r.query("by_x").count().unwrap(), 1);

    let [entry] = &r.query("by_x").run_entries().unwrap()[..] else {
        panic!("one entry");
    };
    assert_eq!(entry.clone().into_parts(), (key, path, vec![Scalar::Null]));

    // A list has no field `x`: it goes, and its entry in the index with it.
    within(&table, |w| w.rm("v").map(drop)).unwrap();
    assert!(query().unwrap().is_empty());
}

/// A database whose table `t` holds at `a/ann` a value whose field `x` is 1, by which the index `by_x` orders it.
/// Its one row holds the name `ann`, or none where it is `older`, as those of ArborDb 1.0.
fn indexed_ann(older: bool) -> Stored {
    let stored = Stored::new(|db| {
        let table = db.open_table("t").unwrap();
        table.create_index(&index("a/*", false)).unwrap();
        within(&table, |w| {
            w.store("a/ann", &BTreeMap::from([(String::from("x"), 1_i64)]))
        })
        .unwrap();
    });

    if older {
        older_indexes::forget_names(&stored.path, &[false]);
    }

    stored
}

/// The value at `a/ann`, as a query finds it.
type Ann = BTreeMap<String, i64>;

/// Asserts that `query` finds the value at `a/ann` where it needs none of the names that its row holds,
/// and is corrupt where it does.
#[track_caller]
fn assert_names_needed<'t>(what: &str, query: impl Fn() -> IndexQuery<'t>) {
    assert_corrupt(what, query().run_paths());
    assert_corrupt(what, query().run_entries());

    assert_eq!(query().run::<Ann>().unwrap().len(), 1, "{what}");
    assert_eq!(query().run_keys().unwrap().len(), 1, "{what}");
    assert_eq!(query().count().unwrap(), 1, "{what}");
}

#[test]
fn a_query_that_needs_the_names_of_a_corrupted_row_is_corrupt() {
    // What the row holds in place of `ann` and its end, 0xFF.
    let altered: [(&str, &[u8]); 7] = [
        ("no name", b""),
        ("a name with no end", b"ann"),
        ("two names", b"ann\xFFbob\xFF"),
        ("a name, then an empty one", b"ann\xFF\xFF"),
        ("a name that is no text", b"\xE9\xFF"),
        ("a step to the parent for a name", b"..\xFF"),
        ("a step to the directory for a name", b".\xFF"),
    ];

    for (what, names) in altered {
        let stored = indexed_ann(false);
        stored.edit_row(|_, value| {
            assert_eq!(value, b"ann\xFF");
            *value = names.to_vec();
        });

        let table = stored.table();
        {
            let r = table.read().unwrap();
            assert_names_needed(what, || r.query("by_x"));

            let w = table.write().unwrap();
            assert_names_needed(what, || w.query("by_x"));
        }

        // A repair puts the row back.
        assert_eq!(table.repair_index("by_x").unwrap().stale().len(), 1, "{what}");
        assert_eq!(
            table.read().unwrap().query("by_x").run_paths().unwrap().len(),
            1,
            "{what}"
        );
    }
}

#[test]
fn a_query_that_needs_the_columns_of_a_corrupted_row_is_corrupt() {
    for older in [false, true] {
        let stored = indexed_ann(older);
        stored.edit_row(|key, _| {
            // The tag of the type of the column, past the id of the index: none is 0xEE.
            key[4] = 0xEE;
        });

        let table = stored.table();
        let r = table.read().unwrap();
        assert_corrupt("the entries", r.query("by_x").run_entries());

        // It leads to its entity all the same.
        assert_eq!(r.query("by_x").run::<Ann>().unwrap().len(), 1);
        assert_eq!(r.query("by_x").run_keys().unwrap().len(), 1);
        assert_eq!(r.query("by_x").run_paths().unwrap().len(), 1);
        assert_eq!(r.query("by_x").count().unwrap(), 1);
    }
}

#[test]
fn a_query_of_a_row_that_leads_to_no_entity_fails() {
    for older in [false, true] {
        let stored = indexed_ann(older);
        stored.edit_row(|key, _| key.truncate(8));

        let table = stored.table();
        let r = table.read().unwrap();
        let query = || r.query("by_x");
        for (way, answer) in [
            ("run", query().run::<Ann>().map(drop)),
            ("run_keys", query().run_keys().map(drop)),
            ("run_paths", query().run_paths().map(drop)),
            ("run_entries", query().run_entries().map(drop)),
            ("count", query().count().map(|_| ())),
        ] {
            assert_matches!(answer, Err(AdbError::BadKey(_)), "{way}");
        }
    }
}

/// Asserts that `run`, which tells how many of the values at `a/ann`, `a/bob` and `a/cid` a query finds,
/// is corrupt where the query reaches the last one, whose field `x` is 3, and that it never reads it otherwise.
#[track_caller]
fn assert_last_is_corrupt(table: &Table, run: fn(IndexQuery<'_>) -> AdbResult<usize>) {
    let r = table.read().unwrap();
    let query = || r.query("by_x");
    let x = Scalar::I64;

    assert_corrupt("the whole index", run(query()));
    assert_corrupt("a range", run(query().range(x(2)..)));
    assert_corrupt("a limit", run(query().limit(3)));
    assert_corrupt("the last one", run(query().reversed().limit(1)));

    assert_eq!(run(query().range(..x(3))).unwrap(), 2);
    assert_eq!(run(query().range(..x(3)).reversed()).unwrap(), 2);
    assert_eq!(run(query().limit(2)).unwrap(), 2);
    assert_eq!(run(query().range(x(2)..).limit(1)).unwrap(), 1);
}

#[test]
fn a_query_reads_nothing_past_its_range_nor_past_its_limit() {
    for older in [false, true] {
        let stored = Stored::new(|db| {
            let table = db.open_table("t").unwrap();
            table.create_index(&index("a/*", false)).unwrap();
            within(&table, |w| {
                [("a/ann", 1_i64), ("a/bob", 2), ("a/cid", 3)]
                    .into_iter()
                    .try_for_each(|(path, x)| w.store(path, &BTreeMap::from([(String::from("x"), x)])))
            })
            .unwrap();
        });
        if older {
            older_indexes::forget_names(&stored.path, &[false]);
        }

        // The value of `cid`: its root now leads out of it.
        let entries = stored.entries();
        let a = first_child(&entries[&ROOT]);
        let holds_cid = |entry: &[u8]| is_file(entry) && entry.windows(8).any(|bytes| bytes == 3_i64.to_be_bytes());
        let (cid, _) = entries.into_iter().find(|(_, entry)| holds_cid(entry)).unwrap();
        stored.put([(cid, file(a, &[1, 0xFF, 0xFF, 0xFF, 0xFF]))]);
        assert_last_is_corrupt(&stored.table(), |query| query.run::<Ann>().map(|found| found.len()));

        // The name that its row holds: it has no end.
        if !older {
            stored.edit_row(|_, value| assert_eq!(value.pop(), Some(0xFF)));
            assert_last_is_corrupt(&stored.table(), |query| query.run_paths().map(|found| found.len()));
            assert_last_is_corrupt(&stored.table(), |query| query.run_entries().map(|found| found.len()));
        }
    }
}

#[test]
fn a_value_whose_indexed_column_is_corrupted_stays_until_its_index_is_deleted() {
    VERSIONS.into_iter().for_each(assert_stays_until_its_index_is_deleted);
}

/// Asserts that a value laid out in `version`, the indexed column of which is corrupted, is neither replaced
/// nor removed until its index is deleted.
#[track_caller]
fn assert_stays_until_its_index_is_deleted(version: u8) {
    let stored = Stored::new(|db| {
        let table = db.open_table("t").unwrap();
        table.create_index(&index("*", false)).unwrap();
        within(&table, |w| w.store_value("v", &nested(1))).unwrap();
    });

    // An object whose field `x` leads nowhere: nothing tells which entry the index holds for it.
    let v = first_child(&stored.entries()[&ROOT]);
    let mut blob = Blob::new(version);
    let name = blob.bytes(b"x");
    let object = blob.object(&[(name, 1, u32::MAX)]);
    stored.put([(v, file(ROOT, &blob.rooted_at(object)))]);

    let table = stored.table();
    assert_corrupt("store", within(&table, |w| w.store_value("v", &nested(1))));
    assert_corrupt("rm", within(&table, |w| w.rm("v").map(drop)));

    // A check cannot tell either, but names the value, among all those that its index covers.
    for (call, answer) in [
        ("check_index", table.check_index("by_x")),
        ("repair_index", table.repair_index("by_x")),
    ] {
        assert_matches!(answer, Err(AdbError::Corrupt(reason)) if reason.starts_with("'v': "), "{call}");
    }

    assert!(table.delete_index("by_x").unwrap());
    within(&table, |w| w.rm("v").map(drop)).unwrap();
    assert!(!table.read().unwrap().exists("v").unwrap());
}

#[test]
fn an_offset_that_leads_out_of_the_value_is_corrupt() {
    for (version, off) in VERSIONS
        .into_iter()
        .flat_map(|version| [1_000, u32::MAX].map(|off| (version, off)))
    {
        let mut blob = Blob::new(version);
        let list = blob.list(&[off]);
        assert_unreadable("a list", &blob.rooted_at(list), &[WHOLE_READS, LIST_READS]);

        let mut blob = Blob::new(version);
        let name = blob.bytes(b"k");
        let object = blob.object(&[(name, 1, off)]);
        assert_unreadable("an object", &blob.rooted_at(object), &[WHOLE_READS]);

        // The list of its fields, which no vnode is, or the name that it borrows.
        if version == 2 {
            let mut blob = Blob::new(version);
            let text = blob.text("ab");
            let object = blob.sharing(off, &[text]);
            assert_unreadable(
                "an object of no list",
                &blob.rooted_at(object),
                &[WHOLE_READS, OBJECT_READS],
            );

            let mut blob = Blob::new(version);
            let name = blob.bytes(b"k");
            let text = blob.text("ab");
            let names = blob.borrowed_names(&[(name, 1)]);
            let object = blob.sharing(names, &[text]);
            let mut blob = blob.rooted_at(object);
            blob[object as usize - 4..][..4].copy_from_slice(&off.to_be_bytes());
            assert_unreadable("an object of no name", &blob, &[WHOLE_READS, OBJECT_READS]);
        }

        // The root itself.
        let mut blob = Blob::new(version);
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
        for version in VERSIONS {
            let mut blob = Blob::new(version);
            let text = blob.text("ab");
            let list = blob.list(&[text]);
            let mut blob = blob.rooted_at(list);
            blob[list as usize + 1..][..4].copy_from_slice(&count.to_be_bytes());
            assert_unreadable("a list", &blob, &[WHOLE_READS, LIST_READS, ARRAY_READS]);

            // The element itself is sound: a read of it alone may find it, as it does in version 2.
            let element = Stored::of(&blob).table().read().unwrap().get("v", "[0]");
            match version {
                1 => assert_corrupt("its element", element),
                _ => assert_eq!(element.unwrap(), Some(Scalar::Str(String::from("ab")))),
            }

            // In version 2, the list of the fields tells how many there are:
            // in one byte, or in four where they are many.
            for fields in [1, FEW + 1] {
                let mut blob = Blob::new(version);
                let entries: Vec<(u32, usize, u32)> = (0..fields)
                    .map(|n| (blob.bytes(format!("{n:02}").as_bytes()), 2, blob.text("ab")))
                    .collect();
                let at = blob.next() as usize + 1;
                let object = blob.object(&entries);
                let mut blob = blob.rooted_at(object);

                if version == 1 || fields > FEW {
                    blob[at..][..4].copy_from_slice(&count.max(fields as u32 + 1).to_be_bytes());
                } else {
                    blob[at] = u8::try_from(count).unwrap_or(u8::MAX);
                }
                assert_unreadable(&format!("an object of {fields}"), &blob, &[WHOLE_READS, OBJECT_READS]);
            }
        }

        // The children of a directory.
        let stored = Stored::holding(&["d/v"]);
        let d = first_child(&stored.entries()[&ROOT]);
        let mut entry = stored.entries()[&d].clone();
        let at = payload_at(&entry);
        entry[at..at + 4].copy_from_slice(&count.to_be_bytes());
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
    VERSIONS.into_iter().for_each(assert_each_vnode_is_read_once);
}

/// Asserts that a read fails where many offsets lead to one vnode, or to one name, of a value laid out in `version`.
#[track_caller]
fn assert_each_vnode_is_read_once(version: u8) {
    // Ten lists, each of which holds the next one ten times over: ten billion texts, for about 500 bytes.
    let mut blob = Blob::new(version);
    let mut root = blob.text("ab");
    for _ in 0..10 {
        root = blob.list(&[root; 10]);
    }

    assert_unreadable("lists of one list", &blob.rooted_at(root), &[WHOLE_READS]);

    // The same text ten thousand times: 640 MiB of them.
    let mut blob = Blob::new(version);
    let text = blob.text(&"x".repeat(64 << 10));
    let list = blob.list(&[text; 10_000]);
    assert_unreadable("a list of one text", &blob.rooted_at(list), &[WHOLE_READS, LIST_READS]);

    // As many of its elements as a type has: 64 MiB of them.
    let mut blob = Blob::new(version);
    let text = blob.text(&"x".repeat(64 << 10));
    let list = blob.list(&[text; 1_000]);
    let array = Stored::of(&blob.rooted_at(list))
        .table()
        .read()
        .unwrap()
        .load::<[String; 1_000]>("v");
    assert_corrupt("an array of one text", array);

    // An object whose fields all have the bytes of one name, whose length takes one byte in version 2.
    let len = if version == 1 { 64 << 10 } else { 255 };
    let mut blob = Blob::new(version);
    let text = blob.text("ab");
    let name = blob.bytes("x".repeat(len).as_bytes());
    let object = blob.object(&[(name, len, text); 10_000]);
    assert_unreadable(
        "an object of one name",
        &blob.rooted_at(object),
        &[WHOLE_READS, OBJECT_READS],
    );

    // A list of one object, whose names are read again at each element.
    let mut blob = Blob::new(version);
    let text = blob.text("ab");
    let name = blob.bytes("x".repeat(len).as_bytes());
    let object = blob.object(&[(name, len, text)]);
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
fn a_name_that_more_objects_share_than_a_store_has_them_share_is_corrupt() {
    // A list of maps, each of which has a text of its own at the same key of 64 KiB, which stands once.
    let maps = |count| {
        let mut blob = Blob::new(2);
        let names = blob.own_name(&"x".repeat(64 << 10));
        let maps: Vec<u32> = (0..count)
            .map(|_| {
                let text = blob.text("ab");

                blob.sharing(names, &[text])
            })
            .collect();
        let list = blob.list(&maps);

        blob.rooted_at(list)
    };
    let load: Operation = |table| {
        let maps = table.read()?.load::<Vec<BTreeMap<String, String>>>("v")?.unwrap();
        assert!(maps.iter().all(|map| map.values().eq(["ab"])));

        Ok(())
    };

    // Ten thousand of them would make 640 MiB of names out of 260 KiB.
    assert_unreadable("many maps", &maps(10_000), &[WHOLE_READS, &[("load of maps", load)]]);

    // A store has as many as ten share it.
    let stored = Stored::of(&maps(10));
    let table = stored.table();
    load(&table).unwrap();
    for (name, read) in WHOLE_READS {
        assert!(read(&table).is_ok(), "{name}");
    }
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
    assert_matches!(
        result,
        Err(AdbError::TooDeep {
            max_depth: 128,
        }),
        "{what}"
    );
}

#[test]
fn a_value_that_a_stack_would_not_hold_is_read_down_to_the_limit() {
    // A store of ArborDb 1.0.0 went as deep as the stack of its thread, which may have been larger than any here.
    for (version, depth) in VERSIONS
        .into_iter()
        .flat_map(|version| [129, 100_000].map(|depth| (version, depth)))
    {
        let mut blob = Blob::new(version);
        let mut root = blob.text("ab");
        for _ in 0..depth {
            root = blob.list(&[root]);
        }

        // It is sound: a read that needs the whole of it does not tell that it is damaged.
        let stored = Stored::of(&blob.rooted_at(root));
        let table = stored.table();
        for (name, read) in WHOLE_READS {
            assert_too_deep(&format!("{name}, {depth} steps"), read(&table));
        }

        // Down to there, it is read a step at a time, and it moves, and goes, as a whole.
        let w = table.write().unwrap();

        assert_eq!(w.get("v", steps(128)).unwrap(), None);
        assert_too_deep("get", w.get("v", steps(129)));

        w.cp("v", "copy").unwrap();
        w.mv("copy", "moved").unwrap();
        assert!(w.rm("v").unwrap());
        w.store_value("moved", &nested(1)).unwrap();
        assert_eq!(w.load_value("moved").unwrap(), Some(nested(1)));
        drop(w);
        drop(table);

        // Where the application allows any depth, a read along one path takes no more stack at each step down.
        let table = stored.table_within(u32::MAX);
        let r = table.read().unwrap();
        let text = Scalar::Str(String::from("ab"));
        assert_eq!(r.get("v", steps(depth)).unwrap(), Some(text));
    }
}

/// The bytes of `{ "k": ["ab", {}, null], "x": 1 }`, laid out in `version`, where each number takes four bytes.
fn by_hand(version: u8) -> Vec<u8> {
    let mut blob = Blob::new(version);
    let elements = [blob.text("ab"), blob.object(&[]), blob.null()];
    let list = blob.list(&elements);
    let number = blob.leaf(7, &[1]);
    let names = blob.bytes(b"kx");
    let object = blob.object(&[(names, 1, list), (names + 1, 1, number)]);

    blob.rooted_at(object)
}

/// The bytes that a store makes of the same value.
fn by_a_store() -> Vec<u8> {
    let text = Value::Leaf(Scalar::Str(String::from("ab")));
    let list = Value::List(vec![text, Value::new_empty_node(), Value::Leaf(Scalar::Null)]);
    let number = Value::Leaf(Scalar::U8(1));
    let value = Value::Node(BTreeMap::from([(String::from("k"), list), (String::from("x"), number)]));

    // It is the value that the tests lay out by hand.
    for version in VERSIONS {
        let stored = Stored::of(&by_hand(version)).table().read().unwrap().load_value("v");
        assert_eq!(stored.unwrap().as_ref(), Some(&value));
    }

    let stored = Stored::new(|db| {
        within(&db.open_table("t").unwrap(), |w| w.store_value("v", &value)).unwrap();
    });
    let entry = stored.entries().into_values().find(|entry| is_file(entry)).unwrap();

    entry[payload_at(&entry)..].to_vec()
}

/// Reads and writes a tree for each bit of an entry, where that bit is flipped, in a database that has an index or
/// none: the entry of a file, which holds `value`, then that of the directory that holds it.
/// It takes a value one step deep alone, less than that of the file, then one as deep as each of the [`LIMITS`].
fn assert_every_read_ends(value: &[u8], index: Option<&IndexDef>) {
    // The entries of the `n`th tree, with the bit `flip` of one of them flipped: the file stands at `v`,
    // in a directory that holds an empty one as well, `e`.
    let tree = |n: u128, (altered, bit): (usize, usize)| {
        let akeys = [(n << 8) + 1, n << 8, (n << 8) + 2];
        let mut entries = [
            file(akeys[1], value),
            directory(ROOT, &[("e", akeys[2]), ("v", akeys[0])]),
            directory(akeys[1], &[]),
        ];
        entries[altered][bit / 8] ^= 1 << (bit % 8);

        akeys.into_iter().zip(entries)
    };

    let file_len = file(0, value).len();
    let directory_len = directory(0, &[("e", 0), ("v", 0)]).len();
    let flips: Vec<(usize, usize)> = [file_len, directory_len]
        .into_iter()
        .enumerate()
        .flat_map(|(altered, len)| (0..len * 8).map(move |bit| (altered, bit)))
        .collect();

    let names: Vec<String> = (0..flips.len()).map(|n| format!("{n:05}")).collect();
    let trees: Vec<(&str, u128)> = names.iter().map(String::as_str).zip((1..).map(|n| n << 8)).collect();

    let stored = Stored::new(|db| {
        let table = db.open_table("t").unwrap();
        within(&table, |w| w.store_value("v", &nested(1))).unwrap();

        if let Some(index) = index {
            table.create_index(index).unwrap();
        }
    });

    stored.put([(ROOT, directory(ROOT, &trees))]);
    stored.put((1..).zip(flips).flat_map(|(n, flip)| tree(n, flip)));

    for max in [1].into_iter().chain(LIMITS) {
        let table = stored.table_within(max);
        for name in &names {
            assert_reads_end(&table, name);
        }
    }
}

/// Reads and writes the tree at `name`: each call ends with a value or an error, whichever it is.
fn assert_reads_end(table: &Table, name: &str) {
    let at = format!("{name}/v");

    let r = table.read().unwrap();
    let _ = r.ls(name);
    let _ = r.kind(at.as_str());
    let _ = r.load_value(at.as_str());
    let _ = r.load::<Value>(at.as_str());
    let _ = r.load::<BTreeMap<String, Vec<String>>>(at.as_str());
    let _ = r.load::<BTreeMap<String, (String, BTreeMap<String, i64>, Option<i64>)>>(at.as_str());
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

    if let Ok(Some(document)) = w.fetch_mut::<DocumentMut<'_>>(at.as_str()) {
        let _ = document.kind();
        let _ = document.get();
    }

    // The transaction is dropped, not committed: each tree is left as it is, and the test waits for no disk.
    let _ = w.cp(name, "copy");
    let _ = w.mv(at.as_str(), "moved/v");
    let _ = w.store_value(at.as_str(), &nested(1));
    let _ = w.mv(name, "moved/again");
    let _ = w.rm(name);
}

#[test]
fn every_read_ends_whichever_bit_of_an_entry_flips() {
    for version in VERSIONS {
        assert_every_read_ends(&by_hand(version), None);
    }
}

#[test]
fn every_read_ends_whichever_bit_of_an_entry_that_a_store_wrote_flips() {
    assert_every_read_ends(&by_a_store(), None);
}

#[test]
fn every_read_ends_whichever_bit_of_an_indexed_entry_flips() {
    assert_every_read_ends(&by_a_store(), Some(&index("*/*", false)));
}

#[test]
fn every_read_by_a_key_ends_whichever_bit_of_an_entry_flips() {
    const D: u128 = 1;
    const V: u128 = 2;

    // The value `null` at `d/v`: the entries of the file, of the directory that holds it, then of the root.
    let mut blob = Blob::new(1);
    let null = blob.null();
    let entries = [
        (V, file(D, &blob.rooted_at(null))),
        (D, directory(ROOT, &[("v", V)])),
        (ROOT, directory(ROOT, &[("d", D)])),
    ];

    // One table for each bit, where that bit is flipped, and one where none is.
    let stored = Stored::new(|_| {});
    let mut tables = vec![String::from("sound")];
    {
        let db = Database::open(&stored.path).unwrap();
        let txn = db.begin_write().unwrap();
        let put = |table: &str, entries: &[(u128, Vec<u8>)]| {
            let mut table = txn.open_table(TableDefinition::<u128, &[u8]>::new(table)).unwrap();
            for (akey, entry) in entries {
                table.insert(akey, entry.as_slice()).unwrap();
            }
        };

        put("sound", &entries);
        for (at, (_, entry)) in entries.iter().enumerate() {
            for bit in 0..entry.len() * 8 {
                let mut altered = entries.clone();
                altered[at].1[bit / 8] ^= 1 << (bit % 8);

                tables.push(format!("{at}_{bit}"));
                put(tables.last().unwrap(), &altered);
            }
        }

        txn.commit().unwrap();
    }

    // The file has its entry, whatever its bits: a read that does not find its way there never tells that it is gone.
    let v = AKey::from(V);
    let mut told = [0; 2];
    let mut check = |what: String, path: AdbResult<Option<APath>>| {
        assert_matches!(path, Ok(Some(_)) | Err(AdbError::Corrupt(_)), "{what}");
        told[usize::from(path.is_ok())] += 1;
    };

    let db = ArborDb::open(&stored.path).unwrap();
    for name in &tables {
        let table = db.open_table(name).unwrap();

        let r = table.read().unwrap();
        check(format!("{name}, in a read"), r.path_of(v));
        let _ = r.load_value(v);
        let _ = r.ls(AKey::from(D));
        if let Ok(view) = r.rooted("d") {
            let _ = view.load_value(v);
            let _ = view.path_of(v);
        }

        let w = table.write().unwrap();
        check(format!("{name}, in a write"), w.path_of(v));
        let _ = w.load_value(v);
        if let Ok(view) = w.rooted("d") {
            let _ = view.load_value(v);
            let _ = view.path_of(v);
        }
    }

    // A bit of the value, or of a name, leaves the way as it was, and one of a key, or of a count, does not.
    let [lost, found] = told;
    assert!(lost > 500 && found > 100, "{lost} lost, {found} found");
}

/// Types of the standard library that each read what an entry holds in a way of their own.
type Standard = Result<
    RangeFrom<(
        Duration,
        SystemTime,
        (IpAddr, SocketAddrV4, SocketAddrV6),
        NonZero<i32>,
        PathBuf,
        Bound<Duration>,
        BTreeMap<SocketAddr, Reverse<i8>>,
    )>,
    char,
>;

#[test]
fn every_load_of_a_standard_type_ends_whichever_bit_of_an_entry_flips() {
    let ip = Ipv6Addr::LOCALHOST;
    let socket = SocketAddrV6::new(ip, 80, 7, 3);
    let addresses = (IpAddr::V6(ip), SocketAddrV4::new(Ipv4Addr::LOCALHOST, 80), socket);
    let start = (
        // Were one more nanosecond read there, no `Duration` would hold it.
        Duration::MAX,
        SystemTime::UNIX_EPOCH + Duration::from_millis(1_500),
        addresses,
        NonZero::<i32>::MIN,
        PathBuf::from("a/b"),
        Bound::Included(Duration::ZERO),
        BTreeMap::from([(SocketAddr::V6(socket), Reverse(-1))]),
    );
    let value: Standard = Ok(start..);

    let stored = Stored::new(|db| within(&db.open_table("t").unwrap(), |w| w.store("v", &value)).unwrap());
    let entry = stored.entries().into_values().find(|entry| is_file(entry)).unwrap();

    // One file for each bit, where that bit is flipped, then one where none is.
    let bits = entry.len() * 8;
    let names: Vec<String> = (0..=bits).map(|bit| format!("{bit:05}")).collect();
    let files: Vec<(&str, u128)> = names.iter().map(String::as_str).zip(1..).collect();
    let flipped = |bit: usize| {
        let mut entry = entry.clone();
        if bit < bits {
            entry[bit / 8] ^= 1 << (bit % 8);
        }

        entry
    };

    stored.put([(ROOT, directory(ROOT, &files))]);
    stored.put(files.iter().enumerate().map(|(bit, (_, akey))| (*akey, flipped(bit))));

    let table = stored.table();
    let r = table.read().unwrap();
    let mut loaded = 0;
    for name in &names {
        loaded += usize::from(r.load::<Standard>(name.as_str()).is_ok());

        let w = table.write().unwrap();
        if let Ok(Some(result)) = w.fetch_mut::<TaggedMut<'_, Standard>>(name.as_str()) {
            let _ = result.get().map(|range| range.map(|range| range.get()));
        }
    }

    assert_eq!(r.load(names[bits].as_str()).unwrap(), Some(value));

    // A bit of a number, or of a text, makes another one of it, and one of an offset, or of a name, leads to nothing.
    let refused = names.len() - loaded;
    assert!(loaded > 500 && refused > 500, "{loaded} loaded, {refused} refused");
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

/// What makes no tree of the directory `a`, of `a/b`, and of the file `a/b/f`, from their keys: the entries to put.
type Tangle = fn(u128, u128, u128) -> Vec<(u128, Vec<u8>)>;

/// Each way for directories to make no tree, beside its name.
const TANGLES: [(&str, Tangle); 4] = [
    ("a directory in itself", |a, _, _| {
        vec![(a, directory(ROOT, &[("b", a)]))]
    }),
    ("a directory in the one that it holds", |a, b, _| {
        vec![(b, directory(a, &[("f", a)]))]
    }),
    ("the root in a directory", |a, b, _| {
        vec![(b, directory(a, &[("f", ROOT)]))]
    }),
    // Ten directories, each of which holds the next one ten times over: ten billion files.
    ("a directory that ten names lead to", |a, b, f| {
        let names = ["0", "1", "2", "3", "4", "5", "6", "7", "8", "9"];
        let ten_times = |parent, akey| directory(parent, &names.map(|name| (name, akey)));

        let mut entries = vec![(b, ten_times(a, 1)), (1, ten_times(b, 2))];
        entries.extend((2..10).map(|n| (n, ten_times(n - 1, n + 1))));
        entries.push((10, ten_times(9, f)));

        entries
    }),
];

impl Stored {
    /// Puts the entries that `tangle` makes of `a/b/f`, which the table `t` holds.
    fn tangle(&self, tangle: Tangle) {
        let entries = self.entries();
        let a = first_child(&entries[&ROOT]);
        let b = first_child(&entries[&a]);
        let f = first_child(&entries[&b]);

        self.put(tangle(a, b, f));
    }
}

/// A pattern that goes down the whole of the directory `a`, whichever of the [`TANGLES`] is made of it.
const WHOLE_OF_A: &str = "a/*/*/*/*/*/*/*/*/*/*/*/*";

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
            table.create_index(&index(WHOLE_OF_A, false)).map(drop)
        }),
    ];

    for (what, tangle) in TANGLES {
        let stored = Stored::holding(&["a/b/f", "v"]);
        stored.tangle(tangle);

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
fn the_check_of_an_index_over_directories_that_make_no_tree_is_corrupt() {
    for (what, tangle) in TANGLES {
        let stored = Stored::new(|db| {
            let table = db.open_table("t").unwrap();
            table.create_index(&index(WHOLE_OF_A, false)).unwrap();
            within(&table, |w| w.store_value("a/b/f", &nested(1))).unwrap();
        });
        stored.tangle(tangle);

        let table = stored.table();
        assert_corrupt(what, table.check_index("by_x"));
        assert_corrupt(what, table.repair_index("by_x"));
    }
}

#[test]
fn the_search_of_an_entity_down_directories_that_make_no_tree_is_corrupt() {
    // The entity stands as deep as the pattern of the index goes.
    let deep = "a/b/f/3/4/5/6/7/8/9/10/11/12";

    for (what, tangle) in TANGLES {
        let stored = Stored::new(|db| {
            let table = db.open_table("t").unwrap();
            table.create_index(&index(WHOLE_OF_A, false)).unwrap();
            within(&table, |w| w.store(deep, &Ann::new())).unwrap();
        });

        // The rows of the index hold no name, as those of ArborDb 1.0: a query looks for the entity down `a`.
        older_indexes::forget_names(&stored.path, &[false]);
        stored.tangle(tangle);

        let table = stored.table();
        let r = table.read().unwrap();
        let query = || r.query("by_x");
        assert_corrupt(what, query().run_paths());
        assert_corrupt(what, query().run_entries());
        assert_corrupt(what, query().under(APath::parse("a").unwrap()).run_keys());
        assert_corrupt(what, query().under(APath::parse("a").unwrap()).count());

        // The one that needs no path goes straight to the entity.
        assert_eq!(query().run::<Ann>().unwrap(), [Ann::new()], "{what}");
        assert_eq!(query().run_keys().unwrap().len(), 1, "{what}");
        assert_eq!(query().count().unwrap(), 1, "{what}");
    }
}

#[test]
fn the_path_of_a_key_through_directories_that_make_no_tree_is_corrupt() {
    for (what, tangle) in TANGLES {
        let stored = Stored::holding(&["a/b/f"]);

        let table = stored.table();
        let f = table.read().unwrap().key_of("a/b/f").unwrap().unwrap();
        drop(table);
        stored.tangle(tangle);

        let table = stored.table();
        let r = table.read().unwrap();
        assert_corrupt(what, r.path_of(f));
        assert_corrupt(what, r.rooted("a").unwrap().path_of(f));

        let w = table.write().unwrap();
        assert_corrupt(what, w.path_of(f));

        // The key itself leads straight to the entry of the file.
        assert_eq!(r.load_value(f).unwrap(), Some(Value::Leaf(Scalar::Null)), "{what}");
    }
}

#[test]
fn the_parents_that_lead_up_without_end_are_corrupt() {
    if !RECORDS_PARENTS {
        return;
    }

    // The directory `a` records as its parent the one that it holds, `b`, or itself.
    for in_itself in [false, true] {
        let stored = Stored::holding(&["a/b/f"]);
        let entries = stored.entries();
        let a = first_child(&entries[&ROOT]);
        let b = first_child(&entries[&a]);
        let f = AKey::from(first_child(&entries[&b]));
        stored.put([(a, directory(if in_itself { a } else { b }, &[("b", b)]))]);

        let table = stored.table();
        let r = table.read().unwrap();
        assert_corrupt("path_of", r.path_of(f));
        assert_corrupt("kind, through a view", r.rooted("a").unwrap().kind(f));

        // The paths lead there as before.
        assert!(r.exists("a/b/f").unwrap());
    }
}

#[test]
fn a_directory_that_leads_to_nothing_is_not_copied_but_goes() {
    let stored = Stored::holding(&["a/f"]);
    let a = first_child(&stored.entries()[&ROOT]);
    stored.put([(a, directory(ROOT, &[("f", 1)]))]);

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

        let r = table.read().unwrap();
        let path = APath::parse(&format!("{deep}/v")).unwrap();
        assert_eq!(r.query("by_x").run_paths().unwrap(), std::slice::from_ref(&path));

        let key = r.key_of(&path).unwrap().unwrap();
        assert_eq!(r.path_of(key).unwrap(), Some(path));
        assert!(r.rooted("d/d").unwrap().exists(key).unwrap());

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
    use std::path::Path;

    use super::*;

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
