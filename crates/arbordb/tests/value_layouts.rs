//! Each value is laid out as the format of its database tells, whatever the call that writes it.
//!
//! In a database of the format of ArborDb 1.0, each object of a value holds the names of its fields,
//! as that release reads them. In a new one, the objects of a value share the names of their fields.
//!
//! The bytes of a value tell its layout by themselves: a read takes either, whatever the format of the database.

mod raw_entries;
mod raw_tables;
mod scalar_stores;

use std::{collections::BTreeMap, path::Path};

use arbordb::{
    data::{DocumentMut, Scalar},
    txn::WriteTxn,
    ArborDb,
    Value,
};

use raw_entries::{entries, file, is_file, payload_at, put, ROOT};
use scalar_stores::{commit, object, readable, stores, text, tmp_db};

/// The layout of the values of the databases that the tests create, which their first byte tells.
const WRITTEN: u8 = if cfg!(arbordb_format_1) { 1 } else { 2 };

/// `{ "age": 30, "name": "Ann" }`, as ArborDb 1.0 writes it.
const ANN: &[u8] = b"\x01\0\0\0\x18\0\x07\x1E\0\x0E\0\0\0\x03Annagename\x02\0\0\0\x02\
                     \0\0\0\x11\0\0\0\x03\0\0\0\x05\0\0\0\x14\0\0\0\x04\0\0\0\x08";

/// Where the age stands in it.
const AGE_AT: usize = 7;

/// The bytes of each value of the table `t` of the database at `path`.
fn values(path: &Path) -> Vec<Vec<u8>> {
    let files = entries(path, "t").into_values().filter(|entry| is_file(entry));

    files.map(|entry| entry[payload_at(&entry)..].to_vec()).collect()
}

/// The bytes that the value at `v` of a new database takes, where `store` stores it.
fn stored(store: impl FnOnce(&WriteTxn)) -> Vec<u8> {
    let (_dir, path) = tmp_db();
    commit(&path, store);

    let [value] = values(&path).try_into().unwrap();

    value
}

/// How many times `name` stands in `value`.
fn times(name: &str, value: &[u8]) -> usize {
    value
        .windows(name.len())
        .filter(|bytes| *bytes == name.as_bytes())
        .count()
}

#[test]
fn a_value_is_laid_out_as_its_database_tells_whatever_the_call_that_writes_it() {
    for (case, store) in stores::<i64>() {
        let (_dir, path) = tmp_db();
        commit(&path, |w| w.store_value("v", &readable(8)).unwrap());
        commit(&path, |w| {
            store(w, &-1);
            w.cp("v", "copy").unwrap();
        });

        let values = values(&path);
        assert!(values.len() > 1, "{case}");
        for value in values {
            assert_eq!(value[0], WRITTEN, "{case}");
        }
    }
}

/// A struct whose names a list of them repeats.
#[derive(Clone)]
#[cfg_attr(feature = "derive", derive(arbordb::AData))]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
struct Pair {
    /// A number.
    field_a: i64,
    /// A text.
    field_b: String,
}

#[test]
fn a_name_stands_once_in_a_value_however_many_of_its_objects_have_it() {
    let pairs: Vec<Pair> = (0..100)
        .map(|n| Pair {
            field_a: n,
            field_b: n.to_string(),
        })
        .collect();

    // The same value, whatever it is stored from, takes the same bytes.
    let as_value = |pair: &Pair| {
        object([
            ("field_a", Value::Leaf(Scalar::I64(pair.field_a))),
            ("field_b", text(&pair.field_b)),
        ])
    };
    let value = Value::List(pairs.iter().map(as_value).collect());
    let maps: Vec<BTreeMap<String, Value>> = pairs
        .iter()
        .map(|pair| {
            BTreeMap::from([
                (String::from("field_a"), Value::Leaf(Scalar::I64(pair.field_a))),
                (String::from("field_b"), text(&pair.field_b)),
            ])
        })
        .collect();

    let bytes = stored(|w| w.store_value("v", &value).unwrap());
    assert_eq!(stored(|w| w.store("v", &value).unwrap()), bytes);
    assert_eq!(stored(|w| w.store("v", &maps).unwrap()), bytes);
    #[cfg(feature = "derive")]
    assert_eq!(stored(|w| w.store("v", &pairs).unwrap()), bytes);
    #[cfg(feature = "serde")]
    assert_eq!(stored(|w| w.store_serde_value("v", &pairs).unwrap()), bytes);

    // So does one whose elements come one at a time.
    let pushed = stored(|w| {
        w.store_value("v", &Value::new_empty_list()).unwrap();
        for pair in &pairs {
            let list: DocumentMut<'_> = w.fetch_mut("v").unwrap().unwrap();
            list.list().push(&as_value(pair)).unwrap();
        }
    });
    assert_eq!(pushed, bytes);

    let expected = if WRITTEN == 1 { pairs.len() } else { 1 };
    for name in ["field_a", "field_b"] {
        assert_eq!(times(name, &bytes), expected, "{name}");
    }

    // Objects of other fields share the names that they have in common: only `field_c` is a new one.
    let others = Value::List(vec![
        as_value(&pairs[0]),
        object([("field_a", text("x")), ("field_b", text("y")), ("field_c", text("z"))]),
        object([("field_b", text("y")), ("field_c", text("z"))]),
    ]);
    let bytes = stored(|w| w.store_value("v", &others).unwrap());
    for (name, objects) in [("field_a", 2), ("field_b", 3), ("field_c", 2)] {
        assert_eq!(times(name, &bytes), if WRITTEN == 1 { objects } else { 1 }, "{name}");
    }
}

#[test]
fn a_value_laid_out_by_arbordb_1_0_stays_so_until_it_is_written_whole_again() {
    let ann = |age: Scalar| object([("age", Value::Leaf(age)), ("name", text("Ann"))]);

    // As if an earlier release had written it, in a database of this one.
    let (_dir, path) = tmp_db();
    commit(&path, |w| w.store("v", &0_i64).unwrap());
    let (akey, _) = entries(&path, "t")
        .into_iter()
        .find(|(_, entry)| is_file(entry))
        .unwrap();
    put(&path, "t", [(akey, file(ROOT, ANN))]);

    let assert_reads = |expected: &Value| {
        let r = ArborDb::open(&path).unwrap().open_table("t").unwrap().read().unwrap();
        let Value::Node(fields) = expected else {
            panic!("an object");
        };

        assert_eq!(r.load_value("v").unwrap().as_ref(), Some(expected));
        assert_eq!(r.load::<BTreeMap<String, Value>>("v").unwrap().as_ref(), Some(fields));
        #[cfg(feature = "serde")]
        assert_eq!(r.load_serde_value("v").unwrap().as_ref(), Some(expected));
        for (name, value) in fields {
            assert_eq!(
                r.get("v", name.as_str()).unwrap().map(Value::Leaf).as_ref(),
                Some(value)
            );
        }
    };
    assert_reads(&ann(Scalar::U8(30)));

    // A scalar of the same width takes the place of another one, and a copy is the same bytes.
    let set = |w: &WriteTxn, age: Scalar| {
        let value: DocumentMut<'_> = w.fetch_mut("v").unwrap().unwrap();
        value.map().get("age").unwrap().unwrap().leaf().set(&age).unwrap();
    };
    commit(&path, |w| {
        set(w, Scalar::U8(31));
        w.cp("v", "copy").unwrap();
    });

    let mut patched = ANN.to_vec();
    assert_eq!(std::mem::replace(&mut patched[AGE_AT], 31), 30);
    assert_eq!(values(&path), [patched.clone(), patched]);
    assert_reads(&ann(Scalar::U8(31)));

    // Any other change writes the whole of it, as a store of the same value does.
    let older = ann(Scalar::U32(31));
    commit(&path, |w| set(w, Scalar::U32(31)));
    assert_reads(&older);

    let entry = &entries(&path, "t")[&akey];
    assert_eq!(
        entry[payload_at(entry)..],
        stored(|w| w.store_value("v", &older).unwrap())
    );
}
