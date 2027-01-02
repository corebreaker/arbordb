//! How deep a value may be nested is for the application to choose, each time it creates or opens its database:
//! 128 steps below its root, unless it sets another limit
//! ([`ArborDbBuilder::max_depth`](arbordb::ArborDbBuilder::max_depth)).
//!
//! The code that stores a value, loads it or drops it calls itself at each step down,
//! and a stack that overflows ends the process: the application alone knows what the stacks of its threads hold.
//! Whatever a value is made from, or loaded as, a store and a read go by the limit of the database:
//! as deep passes, and one step deeper is refused ([`AdbError::TooDeep`]).
//!
//! The file records no limit. A value stored where the limit was higher is sound where it is lower:
//! it is read down to there, copied, moved, replaced and removed,
//! and a read that needs the whole of it tells that it is too deep, not that it is damaged.
//!
//! What a read answers of corrupted bytes, whatever the limit, is told in `corrupted_entries.rs`.

use std::{assert_matches, collections::BTreeMap, fmt::Debug, mem::ManuallyDrop, path::PathBuf, sync::Arc, thread};

use tempfile::TempDir;

use arbordb::{
    access::{Reader, Writer},
    data::{AIdentifiable, AMut, ARef, Document, DocumentMut, Map, MapMut, Scalar, SeqMut},
    export::{JsonExporter, YamlExporter},
    index::{IndexColumn, IndexDef},
    path::VPath,
    txn::{ReadTxn, WriteTxn},
    AData,
    AdbError,
    AdbResult,
    ArborDb,
    FKey,
    NodeKind,
    Table,
    Value,
};

/// The limits that the tests go by: the lowest one, which takes a leaf or an empty container alone, others lower than
/// the default one, that one, and a higher one.
const LIMITS: [u32; 5] = [0, 1, 7, 128, 1_000];

/// Runs `test` on a stack of `mebibytes`. Where it needs a larger one, the process ends, and tells so of that thread.
fn on_a_stack_of(mebibytes: usize, test: impl FnOnce() + Send) {
    thread::scope(|scope| {
        thread::Builder::new()
            .name(format!("on a stack of {mebibytes} MiB"))
            .stack_size(mebibytes << 20)
            .spawn_scoped(scope, test)
            .unwrap()
            .join()
            .unwrap();
    });
}

/// Runs `test` on a stack that holds a value as deep as the highest of the [`LIMITS`],
/// in a build that is not optimized: that of a thread of the test harness, 2 MiB, does not.
fn on_a_large_stack(test: impl FnOnce() + Send) {
    on_a_stack_of(32, test);
}

/// The table `t` of a new database, which takes a value `max` steps deep.
fn table(max: u32) -> Table {
    let db = ArborDb::builder().max_depth(max).create_in_memory().unwrap();

    db.open_table("t").unwrap()
}

/// A number, in `depth` lists and objects by turns, the outermost a list: it stands `depth` steps below the root.
fn nested(depth: u32) -> Value {
    (0..depth)
        .rev()
        .fold(Value::Leaf(Scalar::I64(1)), |value, step| match step % 2 {
            0 => Value::List(vec![value]),
            _ => Value::Node(BTreeMap::from([(String::from("k"), value)])),
        })
}

/// The path of what stands `depth` steps below `base`, where such a value stands.
fn below(base: VPath, depth: u32) -> VPath {
    (0..depth).fold(base, |at, step| match step % 2 {
        0 => at.child_index(0),
        _ => at.child_name("k"),
    })
}

/// Asserts that `result` is the refusal of a vnode that stands more than `max` steps below the root of its value.
#[track_caller]
fn assert_too_deep<T: Debug>(what: &str, max: u32, result: AdbResult<T>) {
    assert_matches!(result, Err(AdbError::TooDeep { max_depth }) if max_depth == max, "{what}, {max} steps");
}

#[test]
fn a_database_takes_a_value_as_deep_as_its_limit_and_no_deeper() {
    // A store goes no further down a value that no stack holds either, whose drop would overflow this one.
    let endless = (0..100_000).fold(Value::new_empty_list(), |value, _| Value::List(vec![value]));
    let endless = ManuallyDrop::new(endless);

    on_a_large_stack(|| {
        for max in LIMITS {
            let table = table(max);
            let w = table.write().unwrap();

            w.store_value("v", &nested(max)).unwrap();
            w.cp("v", "copy").unwrap();
            assert_eq!(w.load_value("v").unwrap(), Some(nested(max)));

            // One step more is refused, and what stands in its place stays.
            assert_too_deep("store_value", max, w.store_value("v", &nested(max + 1)));
            assert_too_deep("store_value of a new one", max, w.store_value("new", &nested(max + 1)));
            assert_too_deep("store_value of an endless one", max, w.store_value("v", &endless));
            assert_eq!(w.ls("").unwrap().len(), 2);
            w.commit().unwrap();

            let r = table.read().unwrap();
            for path in ["v", "copy"] {
                assert_eq!(r.load_value(path).unwrap(), Some(nested(max)));
                assert_eq!(r.get(path, below(VPath::root(), max)).unwrap(), Some(Scalar::I64(1)));
                assert_eq!(
                    r.export_to_json(path, None).unwrap(),
                    nested(max).export_to_json("", None).unwrap()
                );
                assert_eq!(r.export_to_yaml(path).unwrap(), nested(max).export_to_yaml("").unwrap());
            }
        }
    });

    // An application that sets no limit has one of 128 steps.
    let table = ArborDb::create_in_memory().unwrap().open_table("t").unwrap();
    let w = table.write().unwrap();
    w.store_value("v", &nested(128)).unwrap();
    assert_too_deep("store_value", 128, w.store_value("v", &nested(129)));
}

#[test]
fn a_dynamic_value_goes_as_deep_as_the_limit_wherever_it_is_stored_from() {
    // One that no stack holds, whose drop would overflow this one.
    let endless = (0..100_000).fold(Value::new_empty_list(), |value, _| Value::List(vec![value]));
    let endless = ManuallyDrop::new(endless);

    on_a_large_stack(|| {
        for max in LIMITS {
            let table = table(max);
            let w = table.write().unwrap();

            w.store("v", &nested(max)).unwrap();
            assert_too_deep("store", max, w.store("v", &nested(max + 1)));
            assert_too_deep("store of an endless one", max, w.store::<Value>("v", &endless));
            assert_eq!(w.load("v").unwrap(), Some(nested(max)));

            // Through an accessor, it takes the place of any other one, down to the same limit.
            {
                let document: DocumentMut<'_> = w.fetch_mut("v").unwrap().unwrap();
                document.set(&Value::default()).unwrap();
                document.set(&nested(max)).unwrap();
                assert_too_deep("set", max, document.set(&nested(max + 1)));
                assert_too_deep("set to an endless one", max, document.set(&endless));
                assert_eq!(document.get().unwrap(), nested(max));
            }

            // The limit is that of the whole value, of which a part takes the steps that lead to it.
            if max > 0 {
                w.store("list", &vec![nested(max - 1)]).unwrap();
                assert_too_deep("store in a list", max, w.store("list", &vec![nested(max)]));

                let list: SeqMut<'_, Value> = w.fetch_mut("list").unwrap().unwrap();
                list.push(&nested(max - 1)).unwrap();
                assert_too_deep("push", max, list.push(&nested(max)));
                assert_too_deep("set in a list", max, list.get(1).unwrap().unwrap().set(&nested(max)));
                assert_eq!(w.load("list").unwrap(), Some(vec![nested(max - 1), nested(max - 1)]));
            }

            w.commit().unwrap();

            // A reader of the application's own reads it as well, one vnode after the other.
            let r = table.read().unwrap();
            let document: Document<'_> = r.fetch("v").unwrap().unwrap();
            assert_eq!(r.load("v").unwrap(), Some(nested(max)));
            assert_eq!(document.get().unwrap(), nested(max));
            assert_eq!(
                Untold(reader_of(&r, "v")).value_at(&VPath::root()).unwrap(),
                nested(max)
            );
        }
    });
}

#[test]
fn a_value_as_deep_as_the_default_limit_fits_the_smallest_stack() {
    // That of a main thread on Windows, in a build that is not optimized, as the docs of `max_depth` promise.
    let value = nested(128);
    let table = ArborDb::create_in_memory().unwrap().open_table("t").unwrap();

    on_a_stack_of(1, || {
        let w = table.write().unwrap();
        w.store_value("v", &value).unwrap();
        assert_eq!(w.load_value("v").unwrap().as_ref(), Some(&value));

        // As a type, then through an accessor, which compares the value with the one in its file, then adds to it.
        w.store("v", &value).unwrap();
        assert_eq!(w.load("v").unwrap().as_ref(), Some(&value));
        {
            let document: DocumentMut<'_> = w.fetch_mut("v").unwrap().unwrap();
            document.set(&value).unwrap();
            document.list().push(&Value::default()).unwrap();
        }
        w.commit().unwrap();
    });
}

#[cfg(feature = "serde")]
#[test]
fn a_serde_value_as_deep_as_the_default_limit_fits_the_smallest_stack() {
    use serde::{Deserialize, Serialize};

    /// The shape by which the docs of `max_depth` tell how deep a stack goes.
    #[derive(Debug, Deserialize, PartialEq, Serialize)]
    struct Link {
        id:   i64,
        next: Option<Box<Link>>,
    }

    // The `None` of the last link stands 128 steps down.
    let chain = (0..127).fold(
        Link {
            id:   0,
            next: None,
        },
        |link, id| Link {
            id,
            next: Some(Box::new(link)),
        },
    );
    let table = ArborDb::create_in_memory().unwrap().open_table("t").unwrap();

    on_a_stack_of(1, || {
        let w = table.write().unwrap();
        w.store_serde_value("v", &chain).unwrap();
        assert_eq!(w.load_serde_value::<Link>("v").unwrap().as_ref(), Some(&chain));
        w.commit().unwrap();
    });
}

#[cfg(feature = "serde")]
#[test]
fn a_serde_value_goes_as_deep_as_the_limit_and_no_deeper() {
    use serde::{Deserialize, Serialize};

    /// A link of a chain, which holds the next one, if any, in a list.
    #[derive(Debug, Deserialize, PartialEq, Serialize)]
    struct Link(Vec<Option<Link>>);

    let chain = |steps: u32| (0..steps).fold(Link(Vec::new()), |link, _| Link(vec![Some(link)]));

    on_a_large_stack(|| {
        for max in LIMITS {
            let table = table(max);
            let w = table.write().unwrap();

            w.store_serde_value("v", &nested(max)).unwrap();
            w.store_serde_value("chain", &chain(max)).unwrap();
            assert_too_deep("store_serde_value", max, w.store_serde_value("v", &nested(max + 1)));
            assert_too_deep(
                "store_serde_value of a chain",
                max,
                w.store_serde_value("chain", &chain(max + 1)),
            );
            assert_eq!(w.load_serde_value::<Value>("v").unwrap(), Some(nested(max)));
            w.commit().unwrap();

            // An option and a newtype take no step down: the deepest link has one of each around it too.
            let r = table.read().unwrap();
            assert_eq!(r.load_serde_value::<Value>("v").unwrap(), Some(nested(max)));
            assert_eq!(r.load_serde_value::<Link>("chain").unwrap(), Some(chain(max)));
            assert_eq!(r.load_value("v").unwrap(), Some(nested(max)));
        }
    });

    // A `Value` that belongs to no database goes as deep as one takes it by default.
    assert_eq!(Value::from_serde_value(&nested(128)).unwrap(), nested(128));
    assert_eq!(nested(128).to_serde_value::<Value>().unwrap(), nested(128));
    assert_too_deep("from_serde_value", 128, Value::from_serde_value(&nested(129)));
    assert_too_deep("to_serde_value", 128, nested(129).to_serde_value::<Value>());
}

/// An accessor of the application's own, on a reader or a writer, `R`.
struct Raw<R> {
    /// What it reads the value through, or writes it.
    inner: R,
    /// The path that it was opened at, the root of the value.
    base:  VPath,
}

impl<R> AIdentifiable for Raw<R> {
    fn path(&self) -> &VPath {
        &self.base
    }
}

impl<'t> ARef<'t> for Raw<Arc<dyn Reader + 't>> {
    fn open(reader: Arc<dyn Reader + 't>, base: VPath) -> Self {
        Self {
            inner: reader,
            base,
        }
    }
}

impl<'t> AMut<'t> for Raw<Arc<dyn Writer + 't>> {
    fn open(writer: Arc<dyn Writer + 't>, base: VPath) -> Self {
        Self {
            inner: writer,
            base,
        }
    }
}

/// The reader of an accessor on the file at `path`.
fn reader_of(r: &ReadTxn, path: &str) -> Arc<dyn Reader> {
    let accessor: Raw<Arc<dyn Reader>> = r.fetch(path).unwrap().unwrap();

    accessor.inner
}

/// The writer of an accessor on the file at `path`.
fn writer_of<'t>(w: &'t WriteTxn, path: &str) -> Arc<dyn Writer + 't> {
    let accessor: Raw<Arc<dyn Writer + 't>> = w.fetch_mut(path).unwrap().unwrap();

    accessor.inner
}

/// A reader of the application's own around another one, which does not tell how deep a value goes.
struct Untold(Arc<dyn Reader>);

impl Reader for Untold {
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

/// How deep a value goes, as the reader that it is loaded through tells, and the writer that it is stored through:
/// it is stored as a `Null`.
#[derive(Debug, PartialEq)]
struct Told(u32);

impl AData for Told {
    type Mut<'t> = <i64 as AData>::Mut<'t>;
    type Ref<'t> = <i64 as AData>::Ref<'t>;

    fn store<W: Writer>(&self, writer: &W, at: &VPath) -> AdbResult<()> {
        assert_eq!(writer.max_depth(), self.0);

        writer.put_scalar(at, Scalar::Null)
    }

    fn load<R: Reader>(reader: &R, _: &VPath) -> AdbResult<Self> {
        Ok(Self(reader.max_depth()))
    }
}

#[test]
fn a_type_written_by_hand_is_told_the_limit_wherever_it_is_stored_or_loaded() {
    for max in [1, 128, u32::MAX] {
        let table = table(max);
        let w = table.write().unwrap();

        w.store("v", &Told(max)).unwrap();
        assert_eq!(w.load::<Told>("v").unwrap(), Some(Told(max)));
        assert_eq!(Told::load(&writer_of(&w, "v"), &VPath::root()).unwrap(), Told(max));

        // The element that a push builds stands one step below the root of its list.
        w.store("list", &Vec::<Told>::new()).unwrap();
        let list: SeqMut<'_, Told> = w.fetch_mut("list").unwrap().unwrap();
        list.push(&Told(max - 1)).unwrap();
        drop(list);
        w.commit().unwrap();

        let r = table.read().unwrap();
        let reader = reader_of(&r, "v");
        assert_eq!(r.load::<Told>("v").unwrap(), Some(Told(max)));
        assert_eq!(Told::load(&reader, &VPath::root()).unwrap(), Told(max));
        assert_eq!(Told::load(&Untold(reader), &VPath::root()).unwrap(), Told(128));
    }
}

#[test]
fn a_writer_puts_no_vnode_deeper_than_the_limit() {
    on_a_large_stack(|| {
        for max in LIMITS.into_iter().filter(|max| *max > 0) {
            let table = table(max);
            let w = table.write().unwrap();
            w.store_value("v", &nested(max - 1)).unwrap();

            // An object takes the place of the number, one step above the limit: its fields stand at the limit.
            let writer = writer_of(&w, "v");
            let object = below(VPath::root(), max - 1);
            writer.ensure_container(&object, false).unwrap();
            writer.put_scalar(&object.child_name("x"), Scalar::I64(2)).unwrap();
            writer.ensure_container(&object.child_name("y"), true).unwrap();

            // So does a list that an accessor puts there, as long as it holds no element.
            let lists: MapMut<'_, Vec<i64>> = AMut::open(Arc::clone(&writer), object.clone());
            lists.insert("z", &Vec::new()).unwrap();
            let stored = w.load_value("v").unwrap();

            let deeper = object.child_name("y").child_index(0);
            assert_too_deep("put_scalar", max, writer.put_scalar(&deeper, Scalar::Null));
            assert_too_deep("ensure_container", max, writer.ensure_container(&deeper, true));
            assert_too_deep("insert", max, lists.insert("z", &vec![1]));
            assert_eq!(w.load_value("v").unwrap(), stored);
        }
    });
}

/// A database in a file, which each test opens with one limit, then with another.
struct Stored {
    /// The path of the file.
    path: PathBuf,
    /// Its folder, removed with it.
    _dir: TempDir,
}

impl Stored {
    /// A database that takes a value `max` steps deep, whose table `t` is filled by `fill`.
    fn new(max: u32, fill: impl FnOnce(&Table)) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let stored = Self {
            path: dir.path().join("db.redb"),
            _dir: dir,
        };

        let db = ArborDb::builder().max_depth(max).create(&stored.path).unwrap();
        fill(&db.open_table("t").unwrap());

        stored
    }

    /// One whose table `t` holds [`deep`] at `v`.
    fn deep() -> Self {
        Self::new(200, store_deep)
    }

    /// The table `t`, where the database takes a value `max` steps deep.
    fn table(&self, max: u32) -> Table {
        let db = ArborDb::builder().max_depth(max).open(&self.path).unwrap();

        db.open_table("t").unwrap()
    }
}

/// `{ "deep": …, "n": 1 }`, whose deepest vnode, the number 1 as well, stands 200 steps below the root.
fn deep() -> Value {
    Value::Node(BTreeMap::from([
        (String::from("deep"), nested(199)),
        (String::from("n"), Value::Leaf(Scalar::I64(1))),
    ]))
}

/// The path of what stands `depth` steps below the root of that value, down to the deepest vnode.
fn in_deep(depth: u32) -> VPath {
    below(VPath::root().child_name("deep"), depth - 1)
}

/// Stores [`deep`] at `v` in `table`.
fn store_deep(table: &Table) {
    let w = table.write().unwrap();

    w.store_value("v", &deep()).unwrap();
    w.commit().unwrap();
}

#[test]
fn a_value_stored_where_the_limit_was_higher_is_read_down_to_a_lower_one() {
    on_a_large_stack(|| {
        let stored = Stored::deep();

        for max in [1, 7, 128, 199] {
            let table = stored.table(max);
            let r = table.read().unwrap();

            // A single field, that of a type included, and the last container that stands within the limit.
            assert_eq!(r.get("v", "n").unwrap(), Some(Scalar::I64(1)));
            assert_eq!(r.get("v", in_deep(max)).unwrap(), None);
            assert_too_deep("get", max, r.get("v", in_deep(max + 1)));

            assert_too_deep("load_value", max, r.load_value("v"));
            assert_too_deep("load", max, r.load::<Value>("v"));
            let link: FKey = r.link("v").unwrap().unwrap();
            assert_too_deep("follow", max, r.follow(&link));
            assert_too_deep(
                "value_at, one vnode after the other",
                max,
                Untold(reader_of(&r, "v")).value_at(&VPath::root()),
            );
            assert_too_deep("export_to_json", max, r.export_to_json("v", None));
            assert_too_deep("export_to_yaml", max, r.export_to_yaml("v"));
            #[cfg(feature = "serde")]
            assert_too_deep("load_serde_value", max, r.load_serde_value::<Value>("v"));

            let w = table.write().unwrap();
            assert_eq!(w.get("v", "n").unwrap(), Some(Scalar::I64(1)));
            assert_too_deep("get in a write", max, w.get("v", in_deep(max + 1)));
            assert_too_deep("load_value in a write", max, w.load_value("v"));

            // A document reads the parts that stand within the limit, whatever stands beside them.
            let document: DocumentMut<'_> = w.fetch_mut("v").unwrap().unwrap();
            assert_too_deep("get of a document", max, document.get());
            assert_eq!(document.kind().unwrap(), NodeKind::Object);
            assert_eq!(
                document.map().get("n").unwrap().unwrap().get().unwrap(),
                Value::Leaf(Scalar::I64(1))
            );
        }

        assert_eq!(stored.table(200).read().unwrap().load_value("v").unwrap(), Some(deep()));
    });
}

#[test]
fn an_accessor_reads_a_value_deeper_than_the_limit_any_number_of_times() {
    let stored = Stored::deep();
    let table = stored.table(7);

    // Far more bytes than the value has, all together, so that it is checked on the way: it is sound.
    let map: Map<'_, i64> = table.read().unwrap().fetch("v").unwrap().unwrap();
    for _ in 0..20_000 {
        assert_eq!(map.get("n").unwrap().unwrap().get().unwrap(), 1);
    }

    let w = table.write().unwrap();
    let map: MapMut<'_, i64> = w.fetch_mut("v").unwrap().unwrap();
    for _ in 0..20_000 {
        assert_eq!(map.get("n").unwrap().unwrap().get().unwrap(), 1);
    }

    let reader = reader_of(&table.read().unwrap(), "v");
    assert_eq!(reader.kind_at(&in_deep(7)).unwrap(), Some(NodeKind::List));
    assert_too_deep("kind_at", 7, reader.kind_at(&in_deep(8)));
    assert_too_deep("leaf_at", 7, reader.leaf_at(&in_deep(200)));
}

#[test]
fn a_value_deeper_than_the_limit_is_patched_copied_moved_replaced_and_removed_but_never_rewritten() {
    on_a_large_stack(|| {
        let stored = Stored::deep();
        let table = stored.table(7);
        let w = table.write().unwrap();

        // A scalar of the same width takes the place of the other one in the bytes of the value.
        let numbers: MapMut<'_, i64> = w.fetch_mut("v").unwrap().unwrap();
        numbers.get("n").unwrap().unwrap().set(&2).unwrap();
        assert_too_deep("insert", 7, numbers.insert("m", &3));
        assert_too_deep("remove", 7, numbers.remove("n"));
        drop(numbers);

        let texts: MapMut<'_, String> = w.fetch_mut("v").unwrap().unwrap();
        assert_too_deep("set", 7, texts.get("n").unwrap().unwrap().set(&String::from("two")));
        drop(texts);

        w.cp("v", "copy").unwrap();
        w.mv("copy", "moved").unwrap();
        w.cp("v", "gone").unwrap();
        assert!(w.rm("gone").unwrap());
        w.store_value("v", &nested(7)).unwrap();
        assert_eq!(w.load_value("v").unwrap(), Some(nested(7)));
        w.commit().unwrap();
        drop(table);

        let table = stored.table(200);
        let r = table.read().unwrap();
        let Value::Node(mut expected) = deep() else {
            unreachable!("an object")
        };

        expected.insert(String::from("n"), Value::Leaf(Scalar::I64(2)));
        assert_eq!(r.load_value("moved").unwrap(), Some(Value::Node(expected)));
        assert_eq!(r.ls("").unwrap().len(), 2);
    });
}

#[test]
fn an_index_reads_its_columns_however_deep_they_go() {
    on_a_large_stack(|| {
        let index = |name: &str, column| {
            IndexDef::new(
                String::from(name),
                String::from("*"),
                vec![IndexColumn::asc(column)],
                false,
            )
        };

        let stored = Stored::new(200, |table| {
            table.create_index(&index("by_deepest", in_deep(200))).unwrap();
            store_deep(table);
        });

        // How many entities an index leads to: their type reads none of them, but asks how deep they go.
        let table = stored.table(7);
        let found = |name: &str| {
            let entities: Vec<Told> = table.read().unwrap().find(name, &[Scalar::I64(1)]).unwrap();
            assert!(entities.iter().all(|told| *told == Told(7)), "{entities:?}");

            entities.len()
        };

        table
            .create_index(&index("by_n", VPath::root().child_name("n")))
            .unwrap();
        table.create_index(&index("by_other", in_deep(200))).unwrap();
        assert_eq!(["by_deepest", "by_n", "by_other"].map(found), [1, 1, 1]);

        // Each mutation takes the entries of a value out of the indexes, or puts them there.
        let w = table.write().unwrap();
        w.cp("v", "copy").unwrap();
        w.cp("v", "gone").unwrap();
        w.mv("copy", "moved").unwrap();
        assert!(w.rm("gone").unwrap());
        w.commit().unwrap();
        assert_eq!(["by_deepest", "by_n", "by_other"].map(found), [2, 2, 2]);

        let w = table.write().unwrap();
        w.store_value("v", &nested(7)).unwrap();
        w.commit().unwrap();
        assert_eq!(["by_deepest", "by_n", "by_other"].map(found), [1, 1, 1]);
    });
}

#[cfg(feature = "permissions")]
#[test]
fn every_user_of_a_database_goes_by_its_limit() {
    let stored = Stored::new(128, |_| {});
    ArborDb::open(&stored.path).unwrap().change_password("pw").unwrap();

    let mut builder = ArborDb::builder();
    builder.max_depth(7);

    let db = builder.open_with_authentication(&stored.path, "master", "pw").unwrap();
    db.add_user("alice", "secret", false).unwrap();

    for db in [&db, &db.clone().with_authentication("alice", "secret").unwrap()] {
        let table = db.open_table("t").unwrap();
        let w = table.write().unwrap();

        w.store_value("v", &nested(7)).unwrap();
        assert_too_deep("store_value", 7, w.store_value("v", &nested(8)));
    }
}

/// The values of the types that the derive gives how to store and to load.
#[cfg(feature = "derive")]
mod typed {
    use std::{
        any::type_name,
        ops::{Bound, Range},
    };

    use arbordb::data::{IntervalMut, OptMut, TaggedMut};

    use super::*;

    /// A number, or a list or a map of such values.
    #[derive(AData, Clone, Debug, PartialEq)]
    #[arbor(untagged)]
    enum Nested {
        Number(i64),
        List(Vec<Nested>),
        Map(BTreeMap<String, Nested>),
    }

    /// The value of [`nested`](super::nested), typed.
    fn nested(depth: u32) -> Nested {
        (0..depth).rev().fold(Nested::Number(1), |value, step| match step % 2 {
            0 => Nested::List(vec![value]),
            _ => Nested::Map(BTreeMap::from([(String::from("k"), value)])),
        })
    }

    /// A box written by hand, stored as what it holds: the derive does not see through it.
    #[derive(Clone, Debug, PartialEq)]
    struct Boxed<T>(Box<T>);

    impl<T: AData> AData for Boxed<T> {
        type Mut<'t> = T::Mut<'t>;
        type Ref<'t> = T::Ref<'t>;

        fn store<W: Writer>(&self, writer: &W, at: &VPath) -> AdbResult<()> {
            self.0.store(writer, at)
        }

        fn load<R: Reader>(reader: &R, at: &VPath) -> AdbResult<Self> {
            T::load(reader, at).map(|value| Self(Box::new(value)))
        }
    }

    /// A chain of structs, each of which holds the next one in such a box, down to a number.
    #[derive(AData, Clone, Debug, PartialEq)]
    #[arbor(untagged)]
    enum Chain {
        Next(Link),
        End(i64),
    }

    /// A link of a chain, whose `load` looks how far down it is: nothing else would end it, were there no next one.
    #[derive(AData, Clone, Debug, PartialEq)]
    struct Link {
        next: Boxed<Chain>,
    }

    /// A chain whose number stands `steps` steps below the root.
    fn chain(steps: u32) -> Chain {
        (0..steps).fold(Chain::End(1), |chain, _| {
            Chain::Next(Link {
                next: Boxed(Box::new(chain)),
            })
        })
    }

    /// A struct that holds itself, and so has no value.
    #[derive(AData, Debug)]
    struct Ring {
        next: Boxed<Ring>,
    }

    /// A number, or anything else.
    #[derive(AData, Debug, PartialEq)]
    #[arbor(untagged)]
    enum Anything {
        Number(i64),
        Other(Value),
    }

    /// The field of [`deep`] that stands within any limit.
    #[derive(AData, Debug, PartialEq)]
    struct Shallow {
        n: i64,
    }

    #[test]
    fn a_typed_value_goes_as_deep_as_the_limit_and_no_deeper() {
        on_a_large_stack(|| {
            for max in LIMITS {
                let table = table(max);
                let w = table.write().unwrap();

                w.store("v", &nested(max)).unwrap();
                w.store("chain", &chain(max)).unwrap();
                assert_too_deep("store", max, w.store("v", &nested(max + 1)));
                assert_too_deep("store of a chain", max, w.store("chain", &chain(max + 1)));
                assert_eq!(w.load("v").unwrap(), Some(nested(max)));
                w.store_value("empty", &Value::new_empty_node()).unwrap();
                w.commit().unwrap();

                let r = table.read().unwrap();
                assert_eq!(r.load("v").unwrap(), Some(nested(max)));
                assert_eq!(r.load("chain").unwrap(), Some(chain(max)));
                assert_eq!(r.load_value("v").unwrap(), Some(super::nested(max)));
                assert_eq!(
                    Chain::load(&reader_of(&r, "chain"), &VPath::root()).unwrap(),
                    chain(max)
                );

                // A `load` that nothing in the value stops ends past the limit.
                let endless = r.load::<Ring>("empty").unwrap_err().to_string();
                assert!(
                    endless.ends_with("further down each time, and would never end"),
                    "{endless}"
                );
            }
        });
    }

    #[test]
    fn a_typed_value_as_deep_as_the_default_limit_fits_the_smallest_stack() {
        let (value, chain) = (nested(128), chain(128));
        let table = ArborDb::create_in_memory().unwrap().open_table("t").unwrap();

        on_a_stack_of(1, || {
            let w = table.write().unwrap();
            w.store("v", &value).unwrap();
            w.store("chain", &chain).unwrap();
            assert_eq!(w.load("v").unwrap().as_ref(), Some(&value));
            assert_eq!(w.load("chain").unwrap().as_ref(), Some(&chain));
            w.commit().unwrap();
        });
    }

    #[test]
    fn a_part_of_a_value_goes_as_deep_as_the_limit_of_the_whole() {
        on_a_large_stack(|| {
            for max in LIMITS.into_iter().filter(|max| *max > 1) {
                let table = table(max);
                let w = table.write().unwrap();

                // A list, a map and an option in a list each take a step of the depth.
                let (deepest, deeper) = (nested(max - 1), nested(max));
                let list = |value: &Nested| vec![value.clone()];
                let map = |value: &Nested| BTreeMap::from([(String::from("k"), value.clone())]);
                let options = |value: &Nested| vec![Some(value.clone())];

                w.store("list", &list(&deepest)).unwrap();
                w.store("map", &map(&deepest)).unwrap();
                w.store("options", &options(&deepest)).unwrap();
                assert_too_deep("store of a list", max, w.store("list", &list(&deeper)));
                assert_too_deep("store of a map", max, w.store("map", &map(&deeper)));
                assert_too_deep("store of options", max, w.store("options", &options(&deeper)));

                // So do they where an accessor puts the value in one that is stored.
                let elements: SeqMut<'_, Nested> = w.fetch_mut("list").unwrap().unwrap();
                elements.push(&deepest).unwrap();
                assert_too_deep("push", max, elements.push(&deeper));

                let entries: MapMut<'_, Nested> = w.fetch_mut("map").unwrap().unwrap();
                entries.insert("k", &Nested::Number(2)).unwrap();
                entries.insert("k", &deepest).unwrap();
                assert_too_deep("insert", max, entries.insert("k", &deeper));

                let optional: SeqMut<'_, Option<Nested>> = w.fetch_mut("options").unwrap().unwrap();
                let option = optional.get(0).unwrap().unwrap();
                option.clear().unwrap();
                option.set(Some(&deepest)).unwrap();
                assert_too_deep("set", max, option.set(Some(&deeper)));

                let writer = writer_of(&w, "list");
                let store = |value: &Nested| arbordb::access::store(&writer, &VPath::root().child_index(1), value);
                store(&Nested::Number(2)).unwrap();
                store(&deepest).unwrap();
                assert_too_deep("access::store", max, store(&deeper));

                // Each refusal left what stood there.
                assert_eq!(w.load("list").unwrap(), Some(vec![deepest.clone(), deepest.clone()]));
                assert_eq!(w.load("map").unwrap(), Some(map(&deepest)));
                assert_eq!(w.load("options").unwrap(), Some(options(&deepest)));
            }
        });
    }

    /// A struct stored as a list, which holds a value.
    #[derive(AData, Debug, PartialEq)]
    #[arbor(positional)]
    struct Listed {
        n:     i64,
        value: Nested,
    }

    /// Asserts that what `hold` holds a value in takes one step of the depth, however it is stored.
    #[track_caller]
    fn assert_takes_a_step<T: AData + Debug + PartialEq>(w: &WriteTxn, max: u32, hold: impl Fn(Nested) -> T) {
        let (what, deepest, deeper) = (type_name::<T>(), hold(nested(max - 1)), hold(nested(max)));

        w.store("v", &deepest).unwrap();
        assert_too_deep(what, max, w.store("v", &deeper));
        assert_eq!(w.load("v").unwrap().as_ref(), Some(&deepest), "{what}");

        // Through an accessor, the value is built by the `store` of its type, rather than encoded at once.
        w.store("option", &None::<T>).unwrap();
        let option: OptMut<'_, T> = w.fetch_mut("option").unwrap().unwrap();
        option.set(Some(&deepest)).unwrap();
        assert_too_deep(what, max, option.set(Some(&deeper)));
        assert_eq!(w.load("option").unwrap(), Some(Some(deepest)), "{what}");
    }

    #[test]
    fn a_list_whose_type_tells_its_length_takes_a_step_of_the_depth() {
        on_a_large_stack(|| {
            for max in LIMITS.into_iter().filter(|max| *max > 1) {
                let table = table(max);
                let w = table.write().unwrap();

                assert_takes_a_step(&w, max, |value| (1_i64, value));
                assert_takes_a_step(&w, max, |value| [value]);
                assert_takes_a_step(&w, max, |value| Listed {
                    n: 1,
                    value,
                });
            }
        });
    }

    #[test]
    fn a_range_takes_a_step_of_the_depth() {
        on_a_large_stack(|| {
            for max in LIMITS.into_iter().filter(|max| *max > 1) {
                let table = table(max);
                let w = table.write().unwrap();

                assert_takes_a_step(&w, max, |value| Nested::Number(1)..value);
                assert_takes_a_step(&w, max, |value| value..=Nested::Number(1));
                assert_takes_a_step(&w, max, |value| value..);
                assert_takes_a_step(&w, max, |value| ..value);

                // So do its bounds where its accessor sets them, and a refusal leaves both as they were.
                let (deepest, deeper) = (nested(max - 1), nested(max));
                w.store("range", &(Nested::Number(1)..Nested::Number(2))).unwrap();
                let range: IntervalMut<'_, Range<Nested>> = w.fetch_mut("range").unwrap().unwrap();
                range.set(&(deepest.clone()..deepest.clone())).unwrap();
                assert_too_deep("set of a range", max, range.set(&(Nested::Number(1)..deeper)));
                assert_eq!(w.load("range").unwrap(), Some(deepest.clone()..deepest));
            }
        });
    }

    #[test]
    fn a_result_and_a_bound_take_a_step_of_the_depth() {
        on_a_large_stack(|| {
            for max in LIMITS.into_iter().filter(|max| *max > 1) {
                let table = table(max);
                let w = table.write().unwrap();

                assert_takes_a_step(&w, max, Ok::<Nested, i64>);
                assert_takes_a_step(&w, max, Err::<i64, Nested>);
                assert_takes_a_step(&w, max, Bound::Included);
                assert_takes_a_step(&w, max, Bound::Excluded);

                // So does what their accessor puts there, and a refusal leaves the variant that stood there.
                w.store("bound", &Bound::<Nested>::Unbounded).unwrap();
                let bound: TaggedMut<'_, Bound<Nested>> = w.fetch_mut("bound").unwrap().unwrap();
                assert_too_deep("set of a bound", max, bound.set(&Bound::Included(nested(max))));
                assert_eq!(w.load("bound").unwrap(), Some(Bound::<Nested>::Unbounded));

                bound.set(&Bound::Included(nested(max - 1))).unwrap();
                assert_eq!(w.load("bound").unwrap(), Some(Bound::Included(nested(max - 1))));
            }
        });
    }

    #[test]
    fn a_type_that_stays_within_the_limit_loads_from_a_value_that_goes_deeper() {
        on_a_large_stack(|| {
            let stored = Stored::deep();
            let table = stored.table(7);
            let r = table.read().unwrap();

            assert_eq!(
                r.load("v").unwrap(),
                Some(Shallow {
                    n: 1,
                })
            );

            // The variants of an enum are tried in turn, and none of them takes the value: it tells why.
            assert_too_deep("load", 7, r.load::<Nested>("v"));
            assert_too_deep("load of a map", 7, r.load::<BTreeMap<String, Nested>>("v"));
            assert_too_deep("load of anything", 7, r.load::<Anything>("v"));

            let map: Map<'_, Nested> = r.fetch("v").unwrap().unwrap();
            assert_eq!(map.keys().unwrap(), ["deep", "n"]);
        });
    }
}
