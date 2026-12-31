//! The keys of a map, of any type that gives each of them a name (`AMapKey`): the object that the map is stored as
//! holds each value at the name of its key.
//!
//! - A key has one name alone, which tells it apart from any other key: a map loads back whole.
//! - A name that is that of no key is refused, by a `load` and by the accessors of the map: `07`, which reads as the
//!   key 7, would otherwise be an entry that a look-up of that key does not find.
//! - An object holds its entries in the order of their names, and the accessors give the keys in their own.
//! - Two maps that hold the same entries are stored as the same bytes, a `HashMap` as a `BTreeMap` is.
//!
//! What the text of a path makes of the names that a map holds is told in `map_keys.rs`.

use std::{
    assert_matches,
    borrow::Cow,
    cmp::Reverse,
    collections::{BTreeMap, HashMap},
    fmt::Debug,
    hash::{BuildHasherDefault, DefaultHasher, Hash},
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, SocketAddrV4, SocketAddrV6},
    num::{NonZero, Saturating, Wrapping},
    rc::Rc,
    sync::Arc,
};

use jiff::{
    civil::{date, time, Date, Time},
    Timestamp,
};

use uuid::{uuid, Uuid};

use arbordb::{
    access::MemTree,
    data::{encodes_as_stored, AIdentifiable, AMapKey, AMut, AValue, Map, MapMut, Scalar},
    export::JsonExporter,
    path::VPath,
    txn::WriteTxn,
    AData,
    AKey,
    AdbError,
    ArborDb,
    FKey,
    Table,
    Value,
};

/// An empty table of a new database.
fn table() -> Table {
    ArborDb::create_in_memory().unwrap().open_table("t").unwrap()
}

/// An object that holds the number of each of `names` at it, in turn, from 0 on.
fn object(names: &[&str]) -> Value {
    let entries = (0..)
        .zip(names)
        .map(|(n, name)| (String::from(*name), Value::Leaf(Scalar::I64(n))));

    Value::Node(entries.collect())
}

/// Asserts that a map which holds the number of each of `keys` at it, in turn, holds it at the name that stands
/// beside the key, whatever the type of the map, and loads back whole.
#[track_caller]
fn assert_named<K: AMapKey + Hash + Clone + Debug>(w: &WriteTxn, keys: &[(K, &str)]) {
    let names: Vec<&str> = keys.iter().map(|(_, name)| *name).collect();
    let entries = || (0_i64..).zip(keys).map(|(n, (key, _))| (key.clone(), n));
    let sorted: BTreeMap<K, i64> = entries().collect();
    let hashed: HashMap<K, i64> = entries().collect();
    assert_eq!(sorted.len(), keys.len(), "distinct keys");

    w.store("sorted", &sorted).unwrap();
    w.store("hashed", &hashed).unwrap();
    assert_eq!(w.load_value("sorted").unwrap(), Some(object(&names)));
    assert_eq!(w.load_value("hashed").unwrap(), Some(object(&names)));
    assert!(encodes_as_stored(&sorted).unwrap());
    assert!(encodes_as_stored(&hashed).unwrap());

    // Each loads what the other stored.
    assert_eq!(w.load("hashed").unwrap().as_ref(), Some(&sorted));
    assert_eq!(w.load("sorted").unwrap().as_ref(), Some(&hashed));

    // The accessors give the keys in their own order, and each value at its key.
    let map: Map<'_, i64, K> = w.fetch("hashed").unwrap().unwrap();
    assert_eq!(map.keys().unwrap(), sorted.keys().cloned().collect::<Vec<_>>());
    assert_eq!(map.len().unwrap(), keys.len());

    for (n, (key, name)) in (0..).zip(keys) {
        let value = map.get(key.borrow()).unwrap().unwrap();
        assert_eq!(value.get().unwrap(), n, "{key:?}");
        assert_eq!(value.path(), &path_of(name), "{key:?}");
        assert!(map.contains_key(key.borrow()).unwrap(), "{key:?}");

        // The name reads as the key, for a key of another type that holds one, and takes its name.
        assert_eq!(K::from_name(name).as_ref(), Some(key));
    }
}

/// The path of the entry `name` of a map that is a whole value, whatever the name.
fn path_of(name: &str) -> VPath {
    let table = table();
    let w = table.write().unwrap();
    w.store("v", &BTreeMap::from([(String::from(name), 0_i64)])).unwrap();

    let map: Map<'_, i64> = w.fetch("v").unwrap().unwrap();

    map.get(name).unwrap().unwrap().path().clone()
}

/// Asserts that a map whose keys are of the type `K` refuses an object that holds an entry at one of `names`,
/// each of which is that of no key.
#[track_caller]
fn assert_unnamed<K: AMapKey + Hash + Debug>(w: &WriteTxn, names: &[&str]) {
    for name in names {
        w.store_value("v", &object(&[name])).unwrap();

        let map: Map<'_, i64, K> = w.fetch("v").unwrap().unwrap();
        let refusals = [
            w.load::<BTreeMap<K, i64>>("v").map(drop),
            w.load::<HashMap<K, i64>>("v").map(drop),
            map.keys().map(drop),
            w.fetch_mut::<MapMut<'_, i64, K>>("v")
                .unwrap()
                .unwrap()
                .keys()
                .map(drop),
        ];

        for refused in refusals {
            assert_matches!(refused, Err(AdbError::UnexpectedKey(at)) if at == path_of(name), "{name:?}");
        }

        // The entry counts all the same: nothing asks what its key is.
        assert_eq!(map.len().unwrap(), 1, "{name:?}");
    }
}

#[test]
fn an_integer_is_named_by_its_decimal_digits() {
    let table = table();
    let w = table.write().unwrap();

    assert_named(
        &w,
        &[(i8::MIN, "-128"), (-1, "-1"), (0, "0"), (7, "7"), (i8::MAX, "127")],
    );
    assert_named(&w, &[(i16::MIN, "-32768"), (i16::MAX, "32767")]);
    assert_named(&w, &[(i32::MIN, "-2147483648"), (i32::MAX, "2147483647")]);
    assert_named(
        &w,
        &[(i64::MIN, "-9223372036854775808"), (i64::MAX, "9223372036854775807")],
    );
    assert_named(
        &w,
        &[
            (i128::MIN, "-170141183460469231731687303715884105728"),
            (i128::MAX, "170141183460469231731687303715884105727"),
        ],
    );
    assert_named(&w, &[(-3_isize, "-3"), (3, "3")]);

    assert_named(&w, &[(0_u8, "0"), (9, "9"), (10, "10"), (u8::MAX, "255")]);
    assert_named(&w, &[(u16::MAX, "65535")]);
    assert_named(&w, &[(u32::MAX, "4294967295")]);
    assert_named(&w, &[(u64::MAX, "18446744073709551615")]);
    assert_named(&w, &[(u128::MAX, "340282366920938463463374607431768211455")]);
    assert_named(&w, &[(3_usize, "3")]);

    // None is named by another text that reads as it, nor by one past its bounds.
    assert_unnamed::<u8>(
        &w,
        &[
            "", "07", "+7", " 7", "7 ", "-0", "-1", "256", "1.0", "1e2", "0x7", "7_0", "٧", "abc",
        ],
    );
    assert_unnamed::<i64>(&w, &["", "-", "-0", "-07", "+7", "--7", "9223372036854775808"]);
}

#[test]
fn a_nonzero_is_named_as_its_integer() {
    let table = table();
    let w = table.write().unwrap();

    macro_rules! assert_nonzero {
        ($($integer:ident: [$($name:literal),+];)+) => {$({
            let keys = [$(($name.parse::<NonZero<$integer>>().unwrap(), $name)),+];

            assert_named(&w, &keys);
            assert_unnamed::<NonZero<$integer>>(&w, &["", "0", "-0", "07", "+7", "7.0"]);
        })+};
    }

    assert_nonzero! {
        i8: ["-128", "7", "127"];
        i16: ["-32768", "7"];
        i32: ["-2147483648", "7"];
        i64: ["-9223372036854775808", "7"];
        i128: ["-170141183460469231731687303715884105728", "7"];
        isize: ["-7", "7"];
        u8: ["10", "255", "7"];
        u16: ["65535", "7"];
        u32: ["4294967295", "7"];
        u64: ["18446744073709551615", "7"];
        u128: ["340282366920938463463374607431768211455", "7"];
        usize: ["10", "7"];
    }
}

#[test]
fn a_bool_a_char_and_a_text_are_named_by_what_they_print() {
    let table = table();
    let w = table.write().unwrap();

    assert_named(&w, &[(false, "false"), (true, "true")]);
    assert_unnamed::<bool>(&w, &["", "True", "1", "yes", "true "]);

    assert_named(
        &w,
        &[('a', "a"), ('é', "é"), ('.', "."), ('/', "/"), ('\0', "\0"), ('7', "7")],
    );
    assert_unnamed::<char>(&w, &["", "ab", "..", "e\u{301}"]);

    // Any text is the name of a key, whatever the pointer that holds it.
    let texts = ["", ".", "..", "a", "a/b", "a[0]", "é"];
    assert_named(&w, &texts.map(|text| (String::from(text), text)));
    assert_named(&w, &texts.map(|text| (Box::<str>::from(text), text)));
    assert_named(&w, &texts.map(|text| (Rc::<str>::from(text), text)));
    assert_named(&w, &texts.map(|text| (Arc::<str>::from(text), text)));
    assert_named(&w, &texts.map(|text| (Cow::Borrowed(text), text)));
}

#[test]
fn a_uuid_and_the_key_of_an_a_node_are_named_by_the_hyphenated_uuid() {
    let table = table();
    let w = table.write().unwrap();
    let id = uuid!("67e55044-10b1-426f-9247-bb680e5fe0c8");
    let named = "67e55044-10b1-426f-9247-bb680e5fe0c8";

    assert_named(
        &w,
        &[(Uuid::nil(), "00000000-0000-0000-0000-000000000000"), (id, named)],
    );
    assert_unnamed::<Uuid>(
        &w,
        &[
            "",
            "67E55044-10B1-426F-9247-BB680E5FE0C8",
            "67e5504410b1426f9247bb680e5fe0c8",
            "{67e55044-10b1-426f-9247-bb680e5fe0c8}",
            "urn:uuid:67e55044-10b1-426f-9247-bb680e5fe0c8",
        ],
    );

    // An `AKey` prints a prefix, which no name holds.
    assert_named(&w, &[(AKey::from(id), named)]);
    assert_unnamed::<AKey>(&w, &["", &AKey::from(id).to_string()]);
}

#[test]
fn a_link_is_named_by_the_text_that_it_prints() {
    let table = table();
    let w = table.write().unwrap();
    let names = [
        "fkey:$table-12:67e55044-10b1-426f-9247-bb680e5fe0c8",
        "fkey:a/b[0]:00000000-0000-0000-0000-000000000000",
        "fkey:users:67e55044-10b1-426f-9247-bb680e5fe0c8",
    ];

    assert_named(&w, &names.map(|name| (name.parse::<FKey>().unwrap(), name)));
    assert_unnamed::<FKey>(
        &w,
        &[
            "",
            "67e55044-10b1-426f-9247-bb680e5fe0c8",
            "users:67e55044-10b1-426f-9247-bb680e5fe0c8",
            "fkey::67e55044-10b1-426f-9247-bb680e5fe0c8",
            "fkey:users:67E55044-10B1-426F-9247-BB680E5FE0C8",
            "fkey:users:67e5504410b1426f9247bb680e5fe0c8",
        ],
    );
}

#[test]
fn a_date_or_a_time_is_named_by_the_text_of_its_export() {
    let table = table();
    let w = table.write().unwrap();

    assert_named(
        &w,
        &[
            (date(-44, 3, 15), "-000044-03-15"),
            (date(1, 1, 1), "0001-01-01"),
            (date(2026, 6, 28), "2026-06-28"),
            (Date::MAX, "9999-12-31"),
        ],
    );
    assert_unnamed::<Date>(
        &w,
        &[
            "",
            "2026-6-28",
            "20260628",
            "2026-06-28T00:00:00",
            "2026-02-30",
            "44-03-15",
        ],
    );

    assert_named(
        &w,
        &[
            (Time::MIN, "00:00:00"),
            (time(8, 30, 0, 0), "08:30:00"),
            (time(8, 30, 0, 250_000_000), "08:30:00.250"),
            (time(8, 30, 0, 250_001_000), "08:30:00.250001"),
            (Time::MAX, "23:59:59.999999999"),
        ],
    );
    assert_unnamed::<Time>(
        &w,
        &[
            "",
            "08:30",
            "8:30:00",
            "083000",
            "08:30:00.25",
            "08:30:00.0",
            "T08:30:00",
            "24:00:00",
        ],
    );

    let instant = |text: &str| text.parse::<Timestamp>().unwrap();
    assert_named(
        &w,
        &[
            (instant("1969-12-31T23:59:59.5Z"), "1969-12-31T23:59:59.500+00:00"),
            (Timestamp::UNIX_EPOCH, "1970-01-01T00:00:00+00:00"),
            (instant("2026-06-28T08:30:00Z"), "2026-06-28T08:30:00+00:00"),
            (
                instant("2026-06-28T08:30:00.000000001Z"),
                "2026-06-28T08:30:00.000000001+00:00",
            ),
        ],
    );
    assert_unnamed::<Timestamp>(
        &w,
        &[
            "",
            "2026-06-28",
            "2026-06-28T08:30:00Z",
            "2026-06-28T10:30:00+02:00",
            "2026-06-28 08:30:00+00:00",
            "2026-06-28T08:30:00.0+00:00",
        ],
    );

    // What an export writes for the scalar is that name.
    let noon = Value::Leaf(Scalar::DateTime(instant("2026-06-28T12:00:00Z")));
    w.store("noons", &HashMap::from([(instant("2026-06-28T12:00:00Z"), 1_i64)]))
        .unwrap();
    let map: Map<'_, i64> = w.fetch("noons").unwrap().unwrap();
    assert_eq!(
        map.keys().unwrap(),
        [JsonExporter::export_to_json(&noon, "", None).unwrap().trim_matches('"')]
    );
}

#[test]
fn an_address_is_named_by_the_text_that_it_prints_and_by_its_flow_information() {
    let table = table();
    let w = table.write().unwrap();

    let ipv4 = [
        (Ipv4Addr::LOCALHOST, "127.0.0.1"),
        (Ipv4Addr::BROADCAST, "255.255.255.255"),
    ];
    assert_named(&w, &ipv4);
    assert_named(&w, &ipv4.map(|(ip, name)| (IpAddr::V4(ip), name)));
    let not_ipv4 = ["", "127.1", "127.0.0.01", "127.0.0.256", " 127.0.0.1", "127.0.0.1:80"];
    assert_unnamed::<Ipv4Addr>(&w, &not_ipv4);
    assert_unnamed::<Ipv4Addr>(&w, &["::1", "::ffff:127.0.0.1"]);

    let ipv6 = [
        (Ipv6Addr::LOCALHOST, "::1"),
        // Which the address of IPv4 is not.
        (Ipv4Addr::LOCALHOST.to_ipv6_mapped(), "::ffff:127.0.0.1"),
        (Ipv6Addr::new(0xFE80, 0, 0, 1, 0, 0, 0, 0xA), "fe80:0:0:1::a"),
    ];
    assert_named(&w, &ipv6);
    assert_named(&w, &ipv6.map(|(ip, name)| (IpAddr::V6(ip), name)));
    let not_ipv6 = [
        "",
        "0:0:0:0:0:0:0:1",
        "::0001",
        "FE80::1",
        "[::1]",
        "::1%3",
        "::ffff:7f00:1",
    ];
    assert_unnamed::<Ipv6Addr>(&w, &not_ipv6);
    assert_unnamed::<Ipv6Addr>(&w, &["127.0.0.1"]);
    assert_unnamed::<IpAddr>(&w, &[&not_ipv4[..], &not_ipv6].concat());

    let socket_v4 = [
        (SocketAddrV4::new(Ipv4Addr::LOCALHOST, 0), "127.0.0.1:0"),
        (SocketAddrV4::new(Ipv4Addr::LOCALHOST, 8080), "127.0.0.1:8080"),
    ];
    assert_named(&w, &socket_v4);
    assert_named(&w, &socket_v4.map(|(addr, name)| (SocketAddr::V4(addr), name)));
    let not_v4 = [
        "",
        "127.0.0.1",
        "127.0.0.1:",
        "127.0.0.1:080",
        "127.0.0.1:65536",
        "localhost:80",
    ];
    assert_unnamed::<SocketAddrV4>(&w, &not_v4);
    assert_unnamed::<SocketAddrV4>(&w, &["[::1]:80"]);

    // Two of them may differ by their flow information alone, which neither prints.
    let socket_v6 = |port, flowinfo, scope| SocketAddrV6::new(Ipv6Addr::LOCALHOST, port, flowinfo, scope);
    let socket_v6 = [
        (socket_v6(80, 0, 0), "[::1]:80"),
        (socket_v6(80, 0, 3), "[::1%3]:80"),
        (socket_v6(80, 7, 0), "[::1]:80?flowinfo=7"),
        (socket_v6(80, 7, 3), "[::1%3]:80?flowinfo=7"),
    ];
    assert_named(&w, &socket_v6);
    assert_named(&w, &socket_v6.map(|(addr, name)| (SocketAddr::V6(addr), name)));
    let not_v6 = [
        "",
        "::1",
        "[::1]",
        "::1:80",
        "[::1%0]:80",
        "[::1]:80?flowinfo=0",
        "[::1]:80?flowinfo=07",
    ];
    assert_unnamed::<SocketAddrV6>(&w, &not_v6);
    assert_unnamed::<SocketAddrV6>(&w, &["127.0.0.1:80"]);
    assert_unnamed::<SocketAddr>(&w, &[&not_v4[..], &not_v6].concat());

    // What an export writes for the scalar is that name.
    let (addr, name) = socket_v6[3];
    let exported = JsonExporter::export_to_json(&Value::Leaf(addr.to_scalar()), "", None).unwrap();
    assert_eq!(exported.trim_matches('"'), name);
}

#[test]
fn a_wrapper_is_named_as_the_key_that_it_holds() {
    let table = table();
    let w = table.write().unwrap();

    // The accessors give the keys in the order of the wrapper, which a `Reverse` turns round.
    assert_named(&w, &[(Reverse(7_u8), "7"), (Reverse(10), "10")]);
    assert_named(&w, &[(Wrapping(-7_i64), "-7"), (Wrapping(10), "10")]);
    assert_named(&w, &[(Saturating(7_u8), "7"), (Saturating(10), "10")]);
    assert_named(&w, &[(Reverse(date(2026, 6, 28)), "2026-06-28")]);

    let reversed = HashMap::from([(Reverse(7_u8), 0_i64), (Reverse(10), 1)]);
    w.store("v", &reversed).unwrap();
    assert_eq!(
        w.fetch::<Map<'_, i64, Reverse<u8>>>("v")
            .unwrap()
            .unwrap()
            .keys()
            .unwrap(),
        [Reverse(10), Reverse(7)]
    );
    assert_unnamed::<Reverse<u8>>(&w, &["", "07", "256", "Reverse(7)"]);
    assert_unnamed::<Saturating<Wrapping<u8>>>(&w, &["", "07", "256"]);

    // A text is its own name, whatever it is, and two of them stand in the order of the wrapper, not of the names.
    let texts = ["", "..", "a", "a/b", "b"];
    assert_named(&w, &texts.map(|text| (Reverse(String::from(text)), text)));
    assert_named(&w, &texts.map(|text| (Reverse(Wrapping(Arc::<str>::from(text))), text)));

    // The map of the wrappers loads what that of the keys stored.
    w.store("v", &BTreeMap::from([(7_u8, 0_i64), (10, 1)])).unwrap();
    assert_eq!(w.load("v").unwrap(), Some(reversed));
}

#[test]
fn an_entry_is_reached_at_its_key_through_each_accessor() {
    let table = table();

    {
        let w = table.write().unwrap();
        w.store("v", &HashMap::from([(10_u32, 1_i64), (9, 2)])).unwrap();

        {
            let map: MapMut<'_, i64, u32> = w.fetch_mut("v").unwrap().unwrap();
            assert_eq!(map.keys().unwrap(), [9, 10]);
            assert_eq!(map.get(&10).unwrap().unwrap().get().unwrap(), 1);
            assert!(map.get(&1).unwrap().is_none());

            map.get(&9).unwrap().unwrap().set(&20).unwrap();
            map.insert(&100, &3).unwrap();
            map.insert(&10, &4).unwrap();
            assert!(map.remove(&9).unwrap());
            assert!(!map.remove(&9).unwrap());
        }

        w.commit().unwrap();
    }

    let r = table.read().unwrap();
    let map: Map<'_, i64, u32> = r.fetch("v").unwrap().unwrap();
    assert_eq!(map.keys().unwrap(), [10, 100]);
    assert_eq!(map.len().unwrap(), 2);
    assert!(!map.is_empty().unwrap());
    assert!(map.contains_key(&100).unwrap());
    assert!(!map.contains_key(&9).unwrap());
    assert!(map.get(&9).unwrap().is_none());
    assert_eq!(map.get(&10).unwrap().unwrap().get().unwrap(), 4);
    assert_eq!(map.path(), &VPath::root());
    assert_eq!(r.load("v").unwrap(), Some(BTreeMap::from([(10_u32, 4_i64), (100, 3)])));

    // The text of a path reaches it at its name.
    assert_eq!(r.get("v", "100").unwrap(), Some(Scalar::I64(3)));
}

#[test]
fn a_hash_map_takes_any_hasher_that_has_a_default() {
    type Hashed = HashMap<u32, String, BuildHasherDefault<DefaultHasher>>;

    let table = table();
    let w = table.write().unwrap();
    let map: Hashed = (0..100).map(|n| (n, n.to_string())).collect();

    w.store("v", &map).unwrap();
    assert_eq!(w.load::<Hashed>("v").unwrap().as_ref(), Some(&map));
    assert_eq!(w.load("v").unwrap(), Some(map.into_iter().collect::<BTreeMap<_, _>>()));
}

/// A number whose name tells no more than whether it is odd: many of them have the same one.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
struct Parity(i64);

impl AMapKey for Parity {
    type Borrowed = Self;

    fn name(key: &Self) -> Cow<'_, str> {
        Cow::Borrowed(if key.0 % 2 == 0 { "even" } else { "odd" })
    }

    fn from_name(name: &str) -> Option<Self> {
        match name {
            "even" => Some(Self(0)),
            "odd" => Some(Self(1)),
            _ => None,
        }
    }
}

#[test]
fn a_map_that_holds_two_keys_of_one_name_is_refused_whole() {
    let table = table();
    let w = table.write().unwrap();
    let one_of_each = BTreeMap::from([(Parity(0), 1_i64), (Parity(1), 2)]);
    let clash = HashMap::from([(Parity(1), 1_i64), (Parity(2), 2), (Parity(3), 3)]);
    let odd = VPath::root().child_name("odd");

    w.store("v", &one_of_each).unwrap();
    assert_eq!(w.load_value("v").unwrap(), {
        let entries = [("even", 1), ("odd", 2)];
        let entries = entries.map(|(name, n)| (String::from(name), Value::Leaf(Scalar::I64(n))));

        Some(Value::Node(BTreeMap::from(entries)))
    });
    assert_eq!(w.load("v").unwrap(), Some(one_of_each.clone()));

    // Neither the bytes that the map writes straight away nor its `store` drops one of the two entries.
    assert_matches!(w.store("v", &clash), Err(AdbError::NodeWrittenTwice(at)) if at == odd);
    assert_matches!(encodes_as_stored(&clash), Err(AdbError::NodeWrittenTwice(at)) if at == odd);

    // Below the root, the error names the entry in the value: either type of map may stand there.
    let maps = VPath::root().child_name("maps");
    let tree = MemTree::new();
    assert_matches!(
        clash.store(&tree, &maps),
        Err(AdbError::NodeWrittenTwice(at)) if at == maps.child_name("odd")
    );

    let sorted: BTreeMap<Parity, i64> = clash.clone().into_iter().collect();
    assert_matches!(
        w.store("v", &BTreeMap::from([("maps".to_owned(), vec![clash.clone()])])),
        Err(AdbError::NodeWrittenTwice(at)) if at == maps.child_index(0).child_name("odd")
    );
    assert_matches!(
        w.store("v", &(1_i64, sorted)),
        Err(AdbError::NodeWrittenTwice(at)) if at == VPath::root().child_index(1).child_name("odd")
    );

    // Nothing is written, through the transaction or through an accessor of a map of such maps.
    assert_eq!(w.load("v").unwrap(), Some(one_of_each.clone()));

    w.store("maps", &BTreeMap::from([(1_u8, one_of_each.clone())])).unwrap();
    {
        let maps: MapMut<'_, HashMap<Parity, i64>, u8> = w.fetch_mut("maps").unwrap().unwrap();
        for key in [1, 2] {
            assert_matches!(
                maps.insert(&key, &clash),
                Err(AdbError::NodeWrittenTwice(at)) if at.to_string() == format!("{key}/odd")
            );
        }
    }
    assert_eq!(w.load("maps").unwrap(), Some(BTreeMap::from([(1_u8, one_of_each)])));
}

/// A name that a key ignores the case of: it reads from more texts than its own name.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
struct Lower(String);

impl AMapKey for Lower {
    type Borrowed = Self;

    fn name(key: &Self) -> Cow<'_, str> {
        Cow::Borrowed(&key.0)
    }

    fn from_name(name: &str) -> Option<Self> {
        Some(Self(name.to_lowercase()))
    }
}

/// A key that equals any other: a map holds one of them at most.
#[derive(Clone, Debug)]
struct Alike(String);

impl PartialEq for Alike {
    fn eq(&self, _: &Self) -> bool {
        true
    }
}

impl Eq for Alike {}

impl PartialOrd for Alike {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for Alike {
    fn cmp(&self, _: &Self) -> std::cmp::Ordering {
        std::cmp::Ordering::Equal
    }
}

impl Hash for Alike {
    fn hash<H: std::hash::Hasher>(&self, _: &mut H) {}
}

/// Its names are those of the text that it holds.
impl AMapKey for Alike {
    type Borrowed = Self;

    fn name(key: &Self) -> Cow<'_, str> {
        String::name(&key.0)
    }

    fn from_name(name: &str) -> Option<Self> {
        String::from_name(name).map(Self)
    }
}

#[test]
fn a_load_loses_no_entry_whose_key_another_one_has_too() {
    let table = table();
    let w = table.write().unwrap();

    // A key that reads from a text which is not its name: the map has no entry there for a look-up to find.
    assert_named(&w, &[(Lower(String::from("a")), "a"), (Lower(String::from("b")), "b")]);
    assert_unnamed::<Lower>(&w, &["A", "aB"]);

    // Two names whose keys are equal: the map would hold one of the two entries.
    w.store_value("v", &object(&["a", "b"])).unwrap();
    for refused in [
        w.load::<BTreeMap<Alike, i64>>("v").map(drop),
        w.load::<HashMap<Alike, i64>>("v").map(drop),
    ] {
        assert_matches!(refused, Err(AdbError::UnexpectedKey(at)) if at == VPath::root().child_name("b"));
    }
}

#[test]
fn an_unexpected_key_is_told_by_the_path_of_its_entry() {
    let table = table();
    let w = table.write().unwrap();
    let nested = Value::Node(BTreeMap::from([(String::from("1"), object(&["2", "x/y"]))]));
    w.store_value("v", &nested).unwrap();

    let refused = w.load::<BTreeMap<u8, HashMap<u8, i64>>>("v").unwrap_err();
    assert_eq!(refused.to_string(), "unexpected key of a map at '1/x/y'");

    // A map whose keys are texts takes them all.
    assert_eq!(
        w.load("v").unwrap(),
        Some(BTreeMap::from([(
            1_u8,
            BTreeMap::from([(String::from("2"), 0_i64), (String::from("x/y"), 1)])
        )]))
    );
}

#[test]
fn a_map_takes_the_place_of_the_one_that_it_finds_whatever_the_order_of_its_keys() {
    let tree = |entries: &BTreeMap<u32, i64>, stored: &HashMap<u32, i64>| {
        let tree = MemTree::new();
        entries.store(&tree, &VPath::root()).unwrap();

        let tree = MemTree::from(tree.into_value());
        stored.store(&tree, &VPath::root()).unwrap();

        BTreeMap::<u32, i64>::load(&tree, &VPath::root()).unwrap()
    };

    // Names whose order is not that of the numbers, some of which the object there holds already.
    let held = BTreeMap::from([(2, 0), (10, 0), (100, 0)]);
    for stored in [
        HashMap::from([(10, 1), (3, 2)]),
        HashMap::from([(100, 1), (2, 2), (10, 3)]),
        HashMap::from([(100, 1), (2, 2), (10, 3), (1, 4)]),
        HashMap::new(),
    ] {
        assert_eq!(tree(&held, &stored), stored.into_iter().collect::<BTreeMap<_, _>>());
    }
}

// A tree serves one thread at a time, here behind the `Arc<dyn Writer>` that an accessor holds.
#[allow(clippy::arc_with_non_send_sync)]
#[test]
fn the_accessor_of_a_map_takes_its_keys_by_what_they_are_looked_up_by() {
    let tree = Arc::new(MemTree::from(object(&["alice"])));
    let map: MapMut<'_, i64, Arc<str>> = AMut::open(Arc::clone(&tree) as Arc<_>, VPath::root());

    // A key that is a text is looked up by any other text.
    map.insert("bob", &5).unwrap();
    assert_eq!(map.get(&String::from("bob")).unwrap().unwrap().get().unwrap(), 5);
    assert!(map.remove("alice").unwrap());
    assert_eq!(map.keys().unwrap(), [Arc::from("bob")]);
}

/// The types that the derive reads, whose fields are maps.
#[cfg(feature = "derive")]
mod derived {
    use super::*;

    /// A struct that holds a map of each kind.
    #[derive(AData, Debug, PartialEq)]
    struct Board {
        by_rank: BTreeMap<u32, String>,
        by_day:  HashMap<Date, Vec<i64>>,
    }

    #[test]
    fn a_field_may_be_a_map_whose_keys_are_of_any_type() {
        let table = table();
        let w = table.write().unwrap();
        let board = Board {
            by_rank: BTreeMap::from([(2, String::from("bob")), (10, String::from("carol"))]),
            by_day:  HashMap::from([(date(2026, 6, 28), vec![1, 2])]),
        };

        w.store("v", &board).unwrap();
        assert_eq!(w.load("v").unwrap(), Some(board));

        let accessor: ArborBoard<'_> = w.fetch("v").unwrap().unwrap();
        assert_eq!(accessor.by_rank().keys().unwrap(), [2, 10]);
        assert_eq!(accessor.by_rank().get(&10).unwrap().unwrap().get().unwrap(), "carol");

        let days = accessor.by_day().get(&date(2026, 6, 28)).unwrap().unwrap();
        assert_eq!(days.len().unwrap(), 2);
    }

    /// An enum that tells its variants by the keys of their maps, then takes any object.
    #[derive(AData, Debug, PartialEq)]
    #[arbor(untagged)]
    enum Rows {
        Numbered(HashMap<u32, i64>),
        Dated(HashMap<Date, i64>),
        Named(HashMap<String, i64>),
    }

    #[test]
    fn an_untagged_enum_goes_on_to_the_next_variant_where_a_key_is_none_of_a_map() {
        let table = table();
        let w = table.write().unwrap();

        w.store_value("v", &object(&["1", "20"])).unwrap();
        assert_matches!(w.load::<Rows>("v").unwrap(), Some(Rows::Numbered(map)) if map.len() == 2);

        w.store_value("v", &object(&["2026-06-28"])).unwrap();
        assert_matches!(w.load::<Rows>("v").unwrap(), Some(Rows::Dated(map)) if map.len() == 1);

        w.store_value("v", &object(&["1", "2026-06-28"])).unwrap();
        assert_matches!(w.load::<Rows>("v").unwrap(), Some(Rows::Named(map)) if map.len() == 2);
    }
}

/// Maps stored through Serde, which loads them through `AData`, and the other way round.
#[cfg(feature = "serde")]
mod serde {
    use super::*;

    /// Asserts that a map from `key` is stored alike through `AData` and through Serde.
    #[track_caller]
    fn assert_same<K: AMapKey + Hash + Debug + ::serde::Serialize>(w: &WriteTxn, key: K) {
        let map = HashMap::from([(key, 1_i64)]);

        w.store("typed", &map).unwrap();
        w.store_serde_value("bridged", &map).unwrap();
        assert_eq!(w.load_value("typed").unwrap(), w.load_value("bridged").unwrap());
        assert_eq!(w.load("bridged").unwrap(), Some(map));
    }

    #[test]
    fn a_map_is_stored_alike_through_adata_and_through_serde() {
        let table = table();
        let w = table.write().unwrap();

        assert_same(&w, -7_i8);
        assert_same(&w, u64::MAX);
        assert_same(&w, i128::MIN);
        assert_same(&w, true);
        assert_same(&w, 'é');
        assert_same(&w, String::from("a/b"));
        assert_same(&w, NonZero::new(-7_i64).unwrap());

        assert_same(&w, Ipv4Addr::LOCALHOST);
        assert_same(&w, Ipv6Addr::LOCALHOST);
        assert_same(&w, IpAddr::V6(Ipv4Addr::LOCALHOST.to_ipv6_mapped()));
        assert_same(&w, SocketAddrV4::new(Ipv4Addr::LOCALHOST, 80));
        assert_same(&w, SocketAddrV6::new(Ipv6Addr::LOCALHOST, 80, 0, 3));
        assert_same(&w, SocketAddr::new(Ipv6Addr::LOCALHOST.into(), 80));

        assert_same(&w, Reverse(7_u8));
        assert_same(&w, Wrapping(-7_i64));
        assert_same(&w, Saturating(7_u8));
    }
}
