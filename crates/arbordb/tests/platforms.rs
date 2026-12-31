//! A number that the `usize` of the platform does not hold is never taken for another one.
//!
//! ArborDb stores a `usize` in 64 bits, whatever the platform, and a path holds the index of a list in as many.
//! On a platform of 32 bits, whose `usize` holds the lower half of such a number alone:
//!
//! - an integer too large for it fails to load as a `usize`, or as an `isize`, alone or in another type;
//! - an index too large for it leads past the end of the list, for a read as for a write;
//! - a database that a platform of 64 bits created does not open.
//!
//! Each test holds on any platform: the CI runs them on 64 bits, then on 32.

#![cfg(feature = "derive")]

mod raw_tables;

use std::{
    assert_matches,
    collections::BTreeMap,
    fmt::Debug,
    num::{NonZero, Saturating, Wrapping},
    path::PathBuf,
    sync::Arc,
};

use arbordb::{
    access::{self, MemTree, Reader, Writer},
    data::{AIdentifiable, AMut, AValue, Leaf, LeafMut, Scalar},
    export::{JsonExporter, YamlExporter},
    index::{IndexColumn, IndexDef},
    path::VPath,
    AData,
    AdbError,
    AdbResult,
    ArborDb,
    Table,
    Value,
};

use raw_tables::{contents, metadata, set_metadata};

/// A number that 32 bits do not hold, whose lower half is 1.
const WIDE: u64 = (1 << 32) + 1;

/// The first integer past those of an `isize` of 32 bits.
const ABOVE: i64 = 1 << 31;

/// The last integer before those of an `isize` of 32 bits.
const BELOW: i64 = -(1 << 31) - 1;

/// The key of the metadata where a database records how many bits a `usize` has on the platform that created it.
const USIZE_BITS: &str = "usize_bits";

/// An empty table of a new database.
fn table() -> Table {
    ArborDb::create_in_memory().unwrap().open_table("t").unwrap()
}

/// The path of a database that no file holds yet, in a folder of its own.
fn tmp_db() -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("db.redb");

    (dir, path)
}

/// An answer, whose error is told by its text.
fn told<T>(answer: AdbResult<T>) -> Result<T, String> {
    answer.map_err(|error| error.to_string())
}

/// Asserts that a `T` loads from the value that `stored` is stored as: `held`, where the platform holds it.
/// Where it does not, `held` is `None`, and the load fails for `integer`, that the value holds.
#[track_caller]
fn assert_loads<T: AData + Debug + PartialEq>(stored: &impl AData, held: Option<T>, integer: &str) {
    let table = table();
    let w = table.write().unwrap();
    w.store("v", stored).unwrap();

    let expected = held
        .map(Some)
        .ok_or_else(|| format!("conversion failed: this platform has no {integer}"));
    assert_eq!(told(w.load::<T>("v")), expected);
}

/// A struct as a platform of 64 bits may store it, and one of 32 bits load it.
#[derive(AData)]
struct Stored {
    /// An integer that both hold.
    count:  u64,
    /// The one that they may not both hold.
    offset: i64,
}

/// [`Stored`], whose fields are as wide as the platform is.
#[derive(AData, Debug, PartialEq)]
struct Loaded {
    /// An integer that every platform holds.
    count:  usize,
    /// The one that the platform may not hold.
    offset: isize,
}

/// An enum that takes any integer that it finds, by its first variant where that one holds it.
#[derive(AData, Debug, PartialEq)]
#[arbor(untagged)]
enum Number {
    Size(usize),
    Wide(u64),
}

#[test]
fn a_usize_that_the_platform_does_not_hold_fails_to_load_alone_or_in_another_type() {
    let size = usize::try_from(WIDE).ok();
    let integer = "`usize` for 4294967297";

    assert_loads(&WIDE, size, integer);
    assert_loads(&WIDE, size.map(Some), integer);
    assert_loads(&WIDE, size.map(Box::new), integer);
    assert_loads(&WIDE, size.map(Wrapping), integer);
    assert_loads(&WIDE, size.map(Saturating), integer);
    assert_loads(&WIDE, size.and_then(NonZero::new), integer);
    assert_loads(&(true, WIDE), size.map(|size| (true, size)), integer);
    assert_loads(&[1, WIDE], size.map(|size| [1, size]), integer);
    assert_loads(&vec![1, WIDE], size.map(|size| vec![1, size]), integer);
    assert_loads(&(1..WIDE), size.map(|size| 1..size), integer);

    let map = |size| BTreeMap::from([(String::from("k"), size)]);
    assert_loads(&BTreeMap::from([(String::from("k"), WIDE)]), size.map(map), integer);
}

#[test]
fn an_isize_that_the_platform_does_not_hold_fails_to_load_alone_or_in_another_type() {
    for (stored, integer) in [(ABOVE, "`isize` for 2147483648"), (BELOW, "`isize` for -2147483649")] {
        let offset = isize::try_from(stored).ok();

        assert_loads(&stored, offset, integer);
        assert_loads(&stored, offset.and_then(NonZero::new), integer);
        assert_loads(
            &Stored {
                count:  7,
                offset: stored,
            },
            offset.map(|offset| Loaded {
                count: 7,
                offset,
            }),
            integer,
        );
    }
}

#[test]
fn an_integer_that_the_platform_does_not_hold_is_told_as_such_by_each_read_of_it() {
    let table = table();
    let w = table.write().unwrap();
    w.store("v", &WIDE).unwrap();

    let scalar = Scalar::U64(WIDE);
    let leaf: Leaf<'_, usize> = w.fetch("v").unwrap().unwrap();
    let leaf_mut: LeafMut<'_, usize> = w.fetch_mut("v").unwrap().unwrap();

    let expected =
        usize::try_from(WIDE).map_err(|_| "conversion failed: this platform has no `usize` for 4294967297".into());
    for read in [
        usize::from_scalar(&scalar),
        usize::from_scalar_owned(scalar),
        leaf.get(),
        leaf_mut.get(),
        w.get_as("v", "").map(Option::unwrap),
    ] {
        assert_eq!(told(read), expected);
    }

    // It is sound, and loads whole as an integer of 64 bits, to which an enum may come where its first variant fails.
    assert_eq!(w.load("v").unwrap(), Some(WIDE));
    let number = usize::try_from(WIDE).map_or(Number::Wide(WIDE), Number::Size);
    assert_eq!(w.load("v").unwrap(), Some(number));

    #[cfg(feature = "serde")]
    assert_eq!(
        told(w.load_serde_value::<usize>("v").map(Option::unwrap)),
        usize::try_from(WIDE).map_err(|_| "serde error: invalid value: integer `4294967297`, expected usize".into())
    );

    // The key of a map is a text, which that of no `usize` is.
    w.store("v", &BTreeMap::from([(WIDE, true)])).unwrap();
    assert_eq!(
        told(w.load::<BTreeMap<usize, bool>>("v").map(Option::unwrap)),
        usize::try_from(WIDE)
            .map(|size| BTreeMap::from([(size, true)]))
            .map_err(|_| "unexpected key of a map at '4294967297'".into())
    );
}

/// `{ "numbers": [10, 11], "objects": [{ "a": 10 }, { "a": 11 }] }`.
fn lists() -> Value {
    let number = |number| Value::Leaf(Scalar::I64(number));
    let object = |held| Value::Node(BTreeMap::from([(String::from("a"), number(held))]));

    Value::Node(BTreeMap::from([
        (String::from("numbers"), Value::List(vec![number(10), number(11)])),
        (String::from("objects"), Value::List(vec![object(10), object(11)])),
    ]))
}

/// The path of the number that `index` leads to in [`lists`].
fn number(index: u64) -> VPath {
    VPath::root().child_name("numbers").child_index(index)
}

/// The path of the object that `index` leads to in [`lists`].
fn object(index: u64) -> VPath {
    VPath::root().child_name("objects").child_index(index)
}

/// Asserts that [`WIDE`] leads nowhere for `answer`, which tells what `call` does at an index of the lists,
/// as any other index past their end, though its lower half leads to an element.
#[track_caller]
fn assert_leads_nowhere(call: &str, answer: impl Fn(u64) -> String) {
    let nowhere = answer(9);

    assert_ne!(answer(1), nowhere, "{call}");
    assert_eq!(answer(WIDE).replace("4294967297", "9"), nowhere, "{call}");
}

/// A read at an index of the lists, and what it answers.
type Read = fn(&dyn Reader, u64) -> String;

/// Each read of a [`Reader`], at an element or below it.
const READS: [(&str, Read); 8] = [
    ("scalar_at", |reader, index| {
        format!("{:?}", told(reader.scalar_at(&number(index))))
    }),
    ("scalar_at, below", |reader, index| {
        format!("{:?}", told(reader.scalar_at(&object(index).child_name("a"))))
    }),
    ("kind_at", |reader, index| {
        format!("{:?}", told(reader.kind_at(&number(index))))
    }),
    ("exists_at", |reader, index| {
        format!("{:?}", told(reader.exists_at(&number(index))))
    }),
    ("leaf_at", |reader, index| {
        format!("{:?}", told(reader.leaf_at(&number(index))))
    }),
    ("keys_at", |reader, index| {
        format!("{:?}", told(reader.keys_at(&object(index))))
    }),
    ("len_at", |reader, index| {
        format!("{:?}", told(reader.len_at(&object(index))))
    }),
    ("value_at", |reader, index| {
        format!("{:?}", told(reader.value_at(&object(index))))
    }),
];

/// A write at an index of the lists, which tells whether it removed a vnode.
type Write = fn(&dyn Writer, u64) -> AdbResult<bool>;

/// Each write of a [`Writer`], at an element or below it.
const WRITES: [(&str, Write); 8] = [
    ("put_scalar", |writer, index| {
        writer.put_scalar(&number(index), Scalar::I64(9)).map(|()| false)
    }),
    ("put_scalar, of another width", |writer, index| {
        writer.put_scalar(&number(index), Scalar::Null).map(|()| false)
    }),
    ("put_scalar, below", |writer, index| {
        writer
            .put_scalar(&object(index).child_name("a"), Scalar::I64(9))
            .map(|()| false)
    }),
    ("put_scalar, in a new field", |writer, index| {
        writer
            .put_scalar(&object(index).child_name("b"), Scalar::I64(9))
            .map(|()| false)
    }),
    ("ensure_container", |writer, index| {
        writer.ensure_container(&object(index), false).map(|()| false)
    }),
    ("ensure_container, below", |writer, index| {
        writer
            .ensure_container(&object(index).child_name("b"), false)
            .map(|()| false)
    }),
    ("remove", |writer, index| writer.remove(&number(index))),
    ("remove, below", |writer, index| {
        writer.remove(&object(index).child_name("a"))
    }),
];

/// A type whose `store` makes the write that it holds, at the index that it holds.
struct StoredBy(Write, u64);

impl AData for StoredBy {
    type Mut<'t> = LeafMut<'t, i64>;
    type Ref<'t> = Leaf<'t, i64>;

    fn store<W: Writer>(&self, writer: &W, _: &VPath) -> AdbResult<()> {
        (self.0)(writer, self.1).map(drop)
    }

    fn load<R: Reader>(_: &R, _: &VPath) -> AdbResult<Self> {
        unreachable!("only stored")
    }
}

/// An accessor that hands out the writer that it was given.
struct Raw<'t> {
    /// The writer.
    writer: Arc<dyn Writer + 't>,
    /// The path that the accessor was opened at.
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

#[test]
fn an_index_that_the_platform_does_not_hold_leads_nowhere_in_a_stored_value() {
    let table = table();
    let w = table.write().unwrap();
    w.store_value("v", &lists()).unwrap();
    assert_leads_nowhere("WriteTxn::get", |index| {
        format!("{:?}", w.get("v", number(index)).unwrap())
    });
    w.commit().unwrap();

    let r = table.read().unwrap();
    let rooted = r.rooted("").unwrap();
    assert_leads_nowhere("get", |index| format!("{:?}", r.get("v", number(index)).unwrap()));
    assert_leads_nowhere("get, below", |index| {
        format!("{:?}", r.get("v", object(index).child_name("a")).unwrap())
    });
    assert_leads_nowhere("get_as", |index| {
        format!("{:?}", r.get_as::<i64>("v", number(index)).unwrap())
    });
    assert_leads_nowhere("RootedRead::get", |index| {
        format!("{:?}", rooted.get("v", number(index)).unwrap())
    });

    // Nor has the value a column there for an index: it is indexed under `Null`.
    assert_leads_nowhere("the column of an index", |index| {
        let name = format!("by_{index}");
        let columns = vec![IndexColumn::asc(number(index))];
        table
            .create_index(&IndexDef::new(name.clone(), String::from("v"), columns, false))
            .unwrap();

        let entries = table.read().unwrap().query(&name).run_entries().unwrap();
        assert_eq!(entries.len(), 1);

        format!("{:?}", entries[0].columns())
    });
}

#[test]
fn an_index_that_the_platform_does_not_hold_leads_nowhere_in_a_value_in_memory() {
    let value = lists();
    assert_leads_nowhere("get_value", |index| format!("{:?}", value.get_value(number(index))));
    assert_leads_nowhere("get_value_ref", |index| {
        format!("{:?}", value.get_value_ref(object(index).child_name("a")))
    });
    assert_leads_nowhere("export_to_json", |index| {
        format!("{:?}", told(value.export_to_json(object(index), None)))
    });
    assert_leads_nowhere("export_to_yaml", |index| {
        format!("{:?}", told(value.export_to_yaml(object(index))))
    });

    // What a change answers, then what the value holds.
    let changed = |change: &dyn Fn(&mut Value) -> bool| {
        let mut value = lists();
        let answer = change(&mut value);

        format!("{answer}, {value:?}")
    };
    assert_leads_nowhere("get_value_mut", |index| {
        changed(&|value| value.get_value_mut(number(index)).map(Value::clear).is_some())
    });
    assert_leads_nowhere("set_value", |index| {
        changed(&|value| value.set_value(number(index), Value::default()))
    });
    assert_leads_nowhere("set_value, below", |index| {
        changed(&|value| value.set_value(object(index).child_name("b"), Value::default()))
    });
    assert_leads_nowhere("remove_value", |index| {
        changed(&|value| value.remove_value(number(index)))
    });
    assert_leads_nowhere("remove_value, below", |index| {
        changed(&|value| value.remove_value(object(index).child_name("a")))
    });

    for (call, read) in READS {
        assert_leads_nowhere(call, |index| read(&MemTree::from(lists()), index));
    }

    for (call, write) in WRITES {
        assert_leads_nowhere(call, |index| {
            let tree = MemTree::from(lists());
            let answer = told(write(&tree, index));

            format!("{answer:?}, {:?}", tree.to_value())
        });
    }
}

#[test]
fn an_index_that_the_platform_does_not_hold_leads_nowhere_through_an_accessor() {
    let table = table();
    let w = table.write().unwrap();

    // What `answer` tells through the accessor of the lists, then what the file holds.
    let through = |answer: &dyn Fn(&Raw<'_>) -> String| {
        w.store_value("v", &lists()).unwrap();
        let answer = answer(&w.fetch_mut("v").unwrap().unwrap());

        format!("{answer}, {:?}", w.load_value("v").unwrap())
    };

    for (call, read) in READS {
        assert_leads_nowhere(call, |index| through(&|raw| read(&raw.writer, index)));
    }

    // Each write alone, then in the store of a type written by hand.
    for (call, write) in WRITES {
        assert_leads_nowhere(call, |index| {
            through(&|raw| format!("{:?}", told(write(&*raw.writer, index))))
        });
        assert_leads_nowhere(call, |index| {
            through(&|raw| {
                let stored = access::store(&raw.writer, &VPath::root(), &StoredBy(write, index));

                format!("{:?}", told(stored))
            })
        });
    }

    assert_leads_nowhere("access::store", |index| {
        through(&|raw| format!("{:?}", told(access::store(&raw.writer, &number(index), &true))))
    });
}

#[test]
fn a_database_records_the_platform_that_created_it_once_for_all() {
    let (_dir, path) = tmp_db();
    drop(ArborDb::create(&path).unwrap());

    // The databases of ArborDb 1.0 record nothing.
    let here = usize::BITS.to_be_bytes().to_vec();
    assert_eq!(metadata(&path, USIZE_BITS), (!cfg!(arbordb_format_1)).then_some(here));

    // Those created on 32 bits, and those of ArborDb 1.0, stay as such, whatever a wider platform stores there.
    for record in [Some(32_u32.to_be_bytes()), None] {
        let record = record.as_ref().map(|bits| &bits[..]);
        set_metadata(&path, USIZE_BITS, record);

        let table = ArborDb::open(&path).unwrap().open_table("t").unwrap();
        let w = table.write().unwrap();
        w.store("v", &WIDE).unwrap();
        w.commit().unwrap();
        drop(table);

        assert_eq!(metadata(&path, USIZE_BITS).as_deref(), record);
    }
}

#[test]
fn a_platform_refuses_a_database_that_a_wider_one_created_and_leaves_it_as_it_is() {
    let (_dir, path) = tmp_db();
    {
        let table = ArborDb::create(&path).unwrap().open_table("t").unwrap();
        let w = table.write().unwrap();
        w.store("v", &7_u8).unwrap();
        w.commit().unwrap();
    }

    for bits in [32_u32, 64, 128] {
        set_metadata(&path, USIZE_BITS, Some(&bits.to_be_bytes()));
        let before = contents(&path);

        for opened in [ArborDb::open(&path).map(drop), ArborDb::create(&path).map(drop)] {
            if bits <= usize::BITS {
                opened.unwrap();
            } else {
                assert_matches!(opened, Err(AdbError::SchemaMismatch(why)) if why.contains(&format!("{bits} bits")));
            }
        }

        assert_eq!(contents(&path), before, "{bits} bits");
    }
}
