//! The durations, the times and the addresses of the standard library: each is stored as a scalar of its own type.
//!
//! - A `Duration` and a `SystemTime` are no duration and no instant of `jiff`: neither loads as the other, nor as what
//!   the Serde API stores for either.
//! - A store refuses none of them, whatever it holds. A time that the platform does not hold stays as it was stored,
//!   and fails to load as a `SystemTime` alone.
//! - An address of either version loads as an `IpAddr`, and that of a socket as a `SocketAddr`.
//! - An index has them in their order, and a range of addresses goes from one version to the other.
//! - A database requires the feature `standard-scalars` from the first commit that stores one, whatever the call does.
//!
//! The addresses that are the keys of a map are told in `typed_keys.rs`.

mod raw_tables;
mod scalar_stores;

use std::{
    assert_matches,
    collections::BTreeMap,
    fmt::Debug,
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, SocketAddrV4, SocketAddrV6},
    ops::{
        Bound::{self, Excluded, Included, Unbounded},
        RangeBounds,
    },
    time::{Duration, SystemTime},
};

use jiff::{SignedDuration, Timestamp};

use arbordb::{
    data::{encodes_as_stored, AValue, Leaf, LeafMut, Scalar},
    export::{JsonExporter, YamlExporter},
    index::{IndexColumn, IndexDef},
    path::VPath,
    txn::WriteTxn,
    AData,
    AdbError,
    ArborDb,
    FKey,
    Table,
    Value,
};

use raw_tables::required_features;
use scalar_stores::{assert_required_once_stored, commit, object, readable, text, tmp_db};

/// The feature that a database which holds one of these scalars requires.
const STANDARD_SCALARS: &str = "standard-scalars";

/// An IPv6 address.
const IPV6: Ipv6Addr = Ipv6Addr::new(0xFE80, 0, 0, 0, 0, 0, 0, 1);

/// An empty table of a new database.
fn table() -> Table {
    ArborDb::create_in_memory().unwrap().open_table("t").unwrap()
}

/// The time that stands `seconds` seconds past the Unix epoch.
fn past_epoch(seconds: u64) -> SystemTime {
    SystemTime::UNIX_EPOCH + Duration::from_secs(seconds)
}

/// Asserts that `typed` is stored as `scalar`, by its `store` and by the bytes that it writes straight away,
/// that it loads back, and that its accessors read it, and put it in place of another scalar.
#[track_caller]
fn assert_round_trips<T: AData + AValue + Debug + PartialEq>(w: &WriteTxn, typed: T, scalar: Scalar) {
    w.store("v", &typed).unwrap();
    assert_eq!(w.load_value("v").unwrap(), Some(Value::Leaf(scalar.clone())));
    assert!(encodes_as_stored(&typed).unwrap(), "{typed:?}");
    assert_eq!(w.load("v").unwrap().as_ref(), Some(&typed));

    let leaf: Leaf<'_, T> = w.fetch("v").unwrap().unwrap();
    assert_eq!(leaf.get().unwrap(), typed);

    w.store("v", &true).unwrap();
    {
        let leaf: LeafMut<'_, T> = w.fetch_mut("v").unwrap().unwrap();
        leaf.set(&typed).unwrap();
        assert_eq!(leaf.get().unwrap(), typed);
    }
    assert_eq!(w.load("v").unwrap(), Some(scalar));
}

#[test]
fn each_is_stored_as_a_scalar_of_its_type_whatever_it_holds() {
    let table = table();
    let w = table.write().unwrap();

    for duration in [Duration::ZERO, Duration::from_nanos(1), Duration::MAX] {
        assert_round_trips(&w, duration, Scalar::StdDuration(duration));
    }

    for (time, nanos) in [
        (SystemTime::UNIX_EPOCH, 0),
        (SystemTime::UNIX_EPOCH - Duration::from_millis(1_500), -1_500_000_000),
        (past_epoch(1_782_648_000), 1_782_648_000_000_000_000),
        // A day of the year 14645, which no instant of `jiff` reaches.
        (past_epoch(400_000_000_000), 400_000_000_000_000_000_000),
    ] {
        assert_round_trips(&w, time, Scalar::SystemTime(nanos));
    }
    let now = SystemTime::now();
    assert_round_trips(&w, now, now.to_scalar());

    for ip in [Ipv4Addr::UNSPECIFIED, Ipv4Addr::LOCALHOST, Ipv4Addr::BROADCAST] {
        let socket = SocketAddrV4::new(ip, 8080);

        assert_round_trips(&w, ip, Scalar::Ipv4Addr(ip));
        assert_round_trips(&w, IpAddr::V4(ip), Scalar::Ipv4Addr(ip));
        assert_round_trips(&w, socket, Scalar::SocketAddrV4(socket));
        assert_round_trips(&w, SocketAddr::V4(socket), Scalar::SocketAddrV4(socket));
    }

    for ip in [Ipv6Addr::UNSPECIFIED, IPV6, Ipv4Addr::LOCALHOST.to_ipv6_mapped()] {
        let socket = SocketAddrV6::new(ip, u16::MAX, 7, 3);

        assert_round_trips(&w, ip, Scalar::Ipv6Addr(ip));
        assert_round_trips(&w, IpAddr::V6(ip), Scalar::Ipv6Addr(ip));
        assert_round_trips(&w, socket, Scalar::SocketAddrV6(Box::new(socket)));
        assert_round_trips(&w, SocketAddr::V6(socket), Scalar::SocketAddrV6(Box::new(socket)));
    }

    // So they are wherever a type holds them.
    let peers = vec![Some((IpAddr::V4(Ipv4Addr::LOCALHOST), Duration::MAX)), None];
    w.store("v", &peers).unwrap();
    assert_eq!(
        w.get("v", "[0][0]").unwrap(),
        Some(Scalar::Ipv4Addr(Ipv4Addr::LOCALHOST))
    );
    assert_eq!(w.load("v").unwrap(), Some(peers));
}

#[test]
fn each_loads_from_a_scalar_of_its_type_alone() {
    let table = table();
    let w = table.write().unwrap();

    // The names of the types that load the value at `v`. Each other one refuses it, and tells its own name,
    // then that of the scalar found there.
    let loaded_as = |found: &str| {
        let mut names = Vec::new();

        macro_rules! load_as_each {
            ($($name:literal: $typed:ty;)+) => {$(
                match w.load::<$typed>("v") {
                    Ok(_) => names.push($name),
                    Err(refused) => assert_eq!(
                        refused.to_string(),
                        format!("type mismatch: expected {}, found {found}", $name)
                    ),
                }
            )+};
        }

        load_as_each! {
            "std_duration": Duration;
            "system_time": SystemTime;
            "ipv4_addr": Ipv4Addr;
            "ipv6_addr": Ipv6Addr;
            "ip_addr": IpAddr;
            "socket_addr_v4": SocketAddrV4;
            "socket_addr_v6": SocketAddrV6;
            "socket_addr": SocketAddr;
            "duration": SignedDuration;
            "datetime": Timestamp;
            "str": String;
        }

        names
    };

    let ipv4 = Ipv4Addr::LOCALHOST;
    let cases: [(Scalar, &str, &[&str]); 12] = [
        (Scalar::StdDuration(Duration::ZERO), "std_duration", &["std_duration"]),
        (Scalar::SystemTime(0), "system_time", &["system_time"]),
        // An address loads as one of its version, or of any.
        (Scalar::Ipv4Addr(ipv4), "ipv4_addr", &["ipv4_addr", "ip_addr"]),
        (Scalar::Ipv6Addr(IPV6), "ipv6_addr", &["ipv6_addr", "ip_addr"]),
        (
            Scalar::SocketAddrV4(SocketAddrV4::new(ipv4, 80)),
            "socket_addr_v4",
            &["socket_addr_v4", "socket_addr"],
        ),
        (
            Scalar::SocketAddrV6(Box::new(SocketAddrV6::new(IPV6, 80, 0, 0))),
            "socket_addr_v6",
            &["socket_addr_v6", "socket_addr"],
        ),
        // The times of `jiff` stand apart, though they may be the same ones, and so do the texts that print them.
        (Scalar::Duration(SignedDuration::ZERO), "duration", &["duration"]),
        (Scalar::DateTime(Timestamp::UNIX_EPOCH), "datetime", &["datetime"]),
        (Scalar::Str(String::from("127.0.0.1")), "str", &["str"]),
        (Scalar::U64(0), "u64", &[]),
        (Scalar::Bytes(vec![127, 0, 0, 1]), "bytes", &[]),
        (Scalar::Null, "null", &[]),
    ];

    for (scalar, found, names) in cases {
        w.store("v", &scalar).unwrap();

        assert_eq!(loaded_as(found), names, "{scalar:?}");
    }
}

/// A type loads what its own API stored, `AData` or Serde, and nothing that another type stored, or the other API.
#[cfg(feature = "serde")]
#[test]
fn each_loads_through_the_api_that_stored_it_and_so_does_a_time_of_jiff() {
    /// Stores a value at `v`.
    type Store<'a> = Box<dyn Fn(&WriteTxn) + 'a>;
    /// Whether the type of that value loads what is stored at `v`.
    type Load<'a> = Box<dyn Fn(&WriteTxn) -> bool + 'a>;

    let duration = Duration::from_millis(90_500);
    let signed = SignedDuration::try_from(duration).unwrap();
    let time = past_epoch(1_782_648_000);
    let instant = Timestamp::try_from(time).unwrap();
    let ip = IpAddr::V6(IPV6);
    let socket = SocketAddr::new(ip, 8080);

    let mut stores: Vec<(&str, Store<'_>)> = Vec::new();
    let mut loads: Vec<Load<'_>> = Vec::new();

    macro_rules! through_both_apis {
        ($($value:ident: $typed:ty),+) => {$(
            let loads_back = |read: Result<Option<$typed>, AdbError>| match read {
                Ok(read) => {
                    assert_eq!(read, Some($value));
                    true
                }
                Err(_) => false,
            };

            stores.push((stringify!($typed), Box::new(|w| w.store("v", &$value).unwrap())));
            loads.push(Box::new(move |w| loads_back(w.load("v"))));

            stores.push((
                concat!(stringify!($typed), " through Serde"),
                Box::new(|w| w.store_serde_value("v", &$value).unwrap()),
            ));
            loads.push(Box::new(move |w| loads_back(w.load_serde_value("v"))));
        )+};
    }

    through_both_apis!(
        duration: Duration,
        signed: SignedDuration,
        time: SystemTime,
        instant: Timestamp,
        ip: IpAddr,
        socket: SocketAddr
    );

    let table = table();
    let w = table.write().unwrap();
    for (stored, store) in &stores {
        store(&w);

        for ((asked, _), load) in stores.iter().zip(&loads) {
            assert_eq!(load(&w), stored == asked, "{stored} as {asked}");
        }
    }
}

#[test]
fn a_time_that_the_platform_does_not_hold_stays_as_it_was_stored() {
    let table = table();
    let w = table.write().unwrap();

    // Windows counts by 100 nanoseconds.
    w.store("v", &Scalar::SystemTime(1_234_567_891)).unwrap();
    let held = Duration::from_nanos(if cfg!(windows) { 1_234_567_800 } else { 1_234_567_891 });
    assert_eq!(w.load("v").unwrap(), Some(SystemTime::UNIX_EPOCH + held));
    assert_eq!(w.load("v").unwrap(), Some(Scalar::SystemTime(1_234_567_891)));

    for (nanos, printed) in [
        (i128::MAX, "+5391559471918239498981-03-22T13:41:55.884105727+00:00"),
        (i128::MIN, "-5391559471918239495042-10-11T10:18:04.115894272+00:00"),
    ] {
        w.store("v", &vec![Scalar::SystemTime(nanos)]).unwrap();

        assert_matches!(
            w.load::<Vec<SystemTime>>("v"),
            Err(AdbError::Conversion(refusal))
                if refusal == format!("this platform has no `SystemTime` for {printed}")
        );
        assert_eq!(w.load("v").unwrap(), Some(vec![Scalar::SystemTime(nanos)]));

        let value = w.load_value("v").unwrap().unwrap();
        assert_eq!(value.export_to_json("", None).unwrap(), format!(r#"["{printed}"]"#));
    }
}

/// The index `name` of what each value holds at `held`.
fn index(name: &str, column: fn(VPath) -> IndexColumn) -> IndexDef {
    let columns = vec![column(VPath::root().child_name("held"))];

    IndexDef::new(String::from(name), String::from("*"), columns, false)
}

/// Asserts that an index has the values of `sorted` in their order, in a column of either direction,
/// and that a range of them finds those that stand there, and no scalar of another type.
#[track_caller]
fn assert_ordered<T: AData + AValue + Clone + Debug + Ord>(sorted: &[T]) {
    assert!(sorted.is_sorted_by(|value, next| value < next));

    let table = table();
    table.create_index(&index("up", IndexColumn::asc)).unwrap();
    table.create_index(&index("down", IndexColumn::desc)).unwrap();

    let others = [
        Scalar::Null,
        Scalar::Duration(SignedDuration::MAX),
        Scalar::DateTime(Timestamp::MIN),
        Scalar::StdDuration(Duration::ZERO),
        Scalar::SystemTime(0),
        Scalar::Ipv4Addr(Ipv4Addr::UNSPECIFIED),
        Scalar::Ipv6Addr(Ipv6Addr::from(u128::MAX)),
        Scalar::SocketAddrV4(SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, 0)),
        Scalar::SocketAddrV6(Box::new(SocketAddrV6::new(IPV6, 0, 0, 0))),
    ];
    let scalars = others.into_iter().filter(|other| T::from_scalar(other).is_err());

    let w = table.write().unwrap();
    for (at, scalar) in scalars.chain(sorted.iter().rev().map(T::to_scalar)).enumerate() {
        w.store_value(at.to_string(), &object([("held", Value::Leaf(scalar))]))
            .unwrap();
    }

    let held = |index: &str, bounds: (Bound<&T>, Bound<&T>)| {
        let bounds = (bounds.0.map(T::to_scalar), bounds.1.map(T::to_scalar));
        let found = w.query(index).range(bounds).run_entries().unwrap();

        found
            .iter()
            .map(|entry| T::from_scalar(&entry.columns()[0]).unwrap())
            .collect::<Vec<_>>()
    };

    let ends = |value| [Included(value), Excluded(value), Unbounded];
    for lower in sorted.iter().flat_map(ends) {
        for upper in sorted.iter().flat_map(ends) {
            if (lower, upper) == (Unbounded, Unbounded) {
                continue;
            }

            let mut expected = sorted.to_vec();
            expected.retain(|value| (lower, upper).contains(value));
            assert_eq!(held("up", (lower, upper)), expected, "{lower:?}, {upper:?}");

            expected.reverse();
            assert_eq!(held("down", (lower, upper)), expected, "{lower:?}, {upper:?}");
        }
    }

    w.commit().unwrap();
    assert!(table.check_index("up").unwrap().is_sound());
    assert!(table.check_index("down").unwrap().is_sound());
}

#[test]
fn an_index_has_each_type_in_its_order_and_a_range_goes_from_one_version_of_an_address_to_the_other() {
    assert_ordered(&[
        Duration::ZERO,
        Duration::from_nanos(1),
        Duration::from_secs(1),
        Duration::from_secs(256),
        Duration::MAX,
    ]);
    assert_ordered(&[
        SystemTime::UNIX_EPOCH - Duration::from_secs(11_000_000_000),
        SystemTime::UNIX_EPOCH - Duration::from_nanos(100),
        SystemTime::UNIX_EPOCH,
        past_epoch(1_782_648_000),
        past_epoch(400_000_000_000),
    ]);

    let ips = [
        IpAddr::V4(Ipv4Addr::UNSPECIFIED),
        IpAddr::V4(Ipv4Addr::new(9, 255, 255, 255)),
        IpAddr::V4(Ipv4Addr::new(10, 0, 0, 0)),
        IpAddr::V4(Ipv4Addr::BROADCAST),
        IpAddr::V6(Ipv6Addr::UNSPECIFIED),
        IpAddr::V6(IPV6),
    ];
    assert_ordered(&ips);

    let scoped = |port, scope| SocketAddr::V6(SocketAddrV6::new(IPV6, port, 0, scope));
    assert_ordered(&[
        SocketAddr::new(ips[1], u16::MAX),
        SocketAddr::new(ips[2], 0),
        SocketAddr::new(ips[2], 256),
        scoped(80, 0),
        scoped(80, 3),
        scoped(256, 0),
    ]);

    // An address with a port is of another type than one with none, and a duration of `jiff` than one of `std`.
    let table = table();
    table.create_index(&index("up", IndexColumn::asc)).unwrap();
    let r = table.read().unwrap();
    for (lower, upper, expected, found) in [
        (
            ips[0].to_scalar(),
            SocketAddr::new(ips[1], 80).to_scalar(),
            "ipv4_addr",
            "socket_addr_v4",
        ),
        (
            scoped(80, 0).to_scalar(),
            ips[5].to_scalar(),
            "socket_addr_v6",
            "ipv6_addr",
        ),
        (
            SignedDuration::ZERO.to_scalar(),
            Duration::MAX.to_scalar(),
            "duration",
            "std_duration",
        ),
    ] {
        assert_eq!(
            r.query("up").range(lower..upper).count().unwrap_err().to_string(),
            format!("type mismatch: expected {expected}, found {found}")
        );
    }
}

#[test]
fn an_export_tells_each_of_them_by_a_text_and_a_duration_by_its_seconds() {
    let session = object([
        ("lasted", Value::Leaf(Duration::from_millis(90_500).to_scalar())),
        ("since", Value::Leaf(past_epoch(1_782_648_000).to_scalar())),
        ("peer", Value::Leaf(IpAddr::V6(IPV6).to_scalar())),
        (
            "at",
            Value::Leaf(SocketAddr::new(Ipv4Addr::LOCALHOST.into(), 80).to_scalar()),
        ),
    ]);

    assert_eq!(
        session.export_to_json("", None).unwrap(),
        r#"{"at":"127.0.0.1:80","lasted":90.5,"peer":"fe80::1","since":"2026-06-28T12:00:00+00:00"}"#
    );
    assert_eq!(
        session.export_to_yaml("").unwrap().trim_end(),
        [
            r#""at": "127.0.0.1:80""#,
            r#""lasted": 90.5"#,
            r#""peer": "fe80::1""#,
            r#""since": "2026-06-28T12:00:00+00:00""#,
        ]
        .join("\n")
    );
}

#[test]
fn a_database_requires_standard_scalars_from_the_first_commit_that_stores_one() {
    // Whatever the call that stores it,
    let [ip, other]: [IpAddr; 2] = [Ipv4Addr::LOCALHOST.into(), IPV6.into()];
    assert_required_once_stored(STANDARD_SCALARS, &ip, 4, &other);

    // and whatever its type.
    let ipv4 = Ipv4Addr::LOCALHOST;
    for scalar in [
        Duration::ZERO.to_scalar(),
        SystemTime::UNIX_EPOCH.to_scalar(),
        IPV6.to_scalar(),
        SocketAddrV4::new(ipv4, 80).to_scalar(),
        SocketAddrV6::new(IPV6, 80, 0, 0).to_scalar(),
    ] {
        let (_dir, path) = tmp_db();
        commit(&path, |w| w.store("v", &scalar).unwrap());

        assert_eq!(required_features(&path), [STANDARD_SCALARS], "{scalar:?}");
    }

    // A commit that stores a link as well records both features.
    let (_dir, path) = tmp_db();
    commit(&path, |w| {
        let link: FKey = "fkey:users:00000000-0000-0000-0000-000000000007".parse().unwrap();

        w.store("v", &(ip, link)).unwrap();
    });
    assert_eq!(required_features(&path), ["foreign-keys", STANDARD_SCALARS]);
}

#[test]
fn a_database_that_stores_none_of_them_requires_nothing_for_them() {
    let (_dir, path) = tmp_db();

    commit(&path, |w| {
        w.store_value("v", &readable(8)).unwrap();

        // The times of `jiff`, the text of an address, and the key of a map, which is a text.
        w.store("times", &(SignedDuration::MAX, Timestamp::MAX)).unwrap();
        w.store_value("text", &text(&IPV6.to_string())).unwrap();
        w.store("keys", &BTreeMap::from([(IpAddr::V6(IPV6), 1_i64)])).unwrap();

        // The Serde API stores them as the shapes that it has for them.
        #[cfg(feature = "serde")]
        w.store_serde_value("serde", &(Duration::MAX, past_epoch(5), IPV6))
            .unwrap();

        // A write that is refused stores none.
        assert!(w.store("v/below", &IPV6).is_err());
    });

    assert_eq!(required_features(&path), Vec::<String>::new());
}

/// A session, which the derive orders by the address of its peer, then from the latest one.
#[cfg(feature = "derive")]
#[derive(AData, Clone, Debug, PartialEq)]
#[arbor(index(name = "by_peer", columns(peer, since desc)))]
struct Session {
    peer:   IpAddr,
    since:  SystemTime,
    lasted: Option<Duration>,
}

#[cfg(feature = "derive")]
#[test]
fn a_column_of_a_derived_index_reads_each_of_them() {
    let session = |peer: &str, since| Session {
        peer:   peer.parse().unwrap(),
        since:  past_epoch(since),
        lasted: (since > 5).then_some(Duration::from_secs(since)),
    };
    let sessions = [
        session("10.0.0.1", 9),
        session("10.0.0.1", 5),
        session("192.168.0.1", 7),
        session("::1", 8),
    ];

    let table = table();
    table.create_indexes::<Session>("*").unwrap();

    let w = table.write().unwrap();
    for (at, session) in sessions.iter().enumerate().rev() {
        w.store(at.to_string(), session).unwrap();
    }

    assert_eq!(w.query("by_peer").run::<Session>().unwrap(), sessions);
    assert_eq!(
        w.find::<Session>("by_peer", &[sessions[0].peer.to_scalar()]).unwrap(),
        sessions[..2]
    );

    // An open range goes on to the addresses of IPv6.
    let from: IpAddr = "11.0.0.0".parse().unwrap();
    assert_eq!(
        w.query("by_peer").range(from.to_scalar()..).run::<Session>().unwrap(),
        sessions[2..]
    );
}
