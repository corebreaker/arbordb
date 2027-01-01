//! Shared fixtures for the ArborDb benchmark suite.
//!
//! Every bench target that shares the `User` entity (`reads`, `writes`, `indexes`,
//! `deletes`, `dynamic_value`) pulls its dataset, entity type and helpers from here,
//! so the numbers across categories describe the same shape of data. (`lists`
//! defines its own list-bearing entity.) Built behind the `derive` feature (the
//! benches use a `#[derive(AData)]` entity), so they run with `cargo bench
//! --features derive`.
//!
//! `enums` and `fields` compare ways to define one type, and each of them is run through [`store_and_load`].
//!
//! Every database of the suite lives in memory, and every write commits there with no durability
//! (see [`begin_write`]).
//!
//! Each target uses a subset of these helpers, hence the crate-wide `dead_code`
//! allowance.

#![allow(dead_code)]

use std::hint::black_box;

use criterion::{measurement::WallTime, BenchmarkGroup, BenchmarkId, Throughput};

use arbordb::{txn::WriteTxn, AData, ArborDb, Durability, Table};

/// Entities in a read-oriented fixture — enough for a realistic B-tree, small
/// enough that building it once per bench group (a single transaction) stays fast.
pub const DATASET: usize = 2_000;

/// Distinct keys cycled by the mutating benches, so the table never grows without
/// limit across criterion's many iterations.
pub const RING: usize = 500;

/// A flat record with an indexable column plus a few scalars of different types.
#[derive(AData, Clone)]
#[arbor(index(name = "by_age", columns(age)))]
pub struct User {
    pub name:   String,
    pub age:    u32,
    pub email:  String,
    pub score:  i64,
    pub active: bool,
}

impl User {
    /// A deterministic sample; the age is bucketed into 100 values so a `by_age`
    /// lookup returns many hits.
    pub fn sample(i: usize) -> User {
        User {
            name:   format!("user-{i}"),
            age:    (i % 100) as u32,
            email:  format!("user{i}@example.io"),
            score:  i as i64,
            active: i.is_multiple_of(2),
        }
    }
}

/// Begins a write that commits with [`Durability::None`]: nothing of a database in memory survives a crash,
/// yet the engine would write down, at each durable commit, what it would need after one.
pub fn begin_write(table: &Table) -> WriteTxn {
    table.write().expect("begin write").with_durability(Durability::None)
}

/// Values in the list that [`store_and_load`] stores, then loads.
const LISTED: usize = 256;

/// What a run of [`store_and_load`] goes through, for a group to tell the time that each value takes.
pub const LIST: Throughput = Throughput::Elements(LISTED as u64);

/// Benches, under `name`, the `store` of a list of values, each of which `sample` gives, and its `load`.
pub fn store_and_load<T: AData>(group: &mut BenchmarkGroup<'_, WallTime>, name: &str, sample: impl Fn(usize) -> T) {
    let values: Vec<T> = (0..LISTED).map(sample).collect();
    let db = ArborDb::create_in_memory().expect("db");
    let table = db.open_table("lists").expect("table");

    let store = || {
        let w = begin_write(&table);
        w.store("list", black_box(&values)).expect("store");
        w.commit().expect("commit");
    };

    store();

    group.bench_function(BenchmarkId::new("store", name), |b| b.iter(store));

    group.bench_function(BenchmarkId::new("load", name), |b| {
        b.iter(|| {
            let r = table.read().expect("read");
            let values: Option<Vec<T>> = r.load(black_box("list")).expect("load");

            black_box(values);
        })
    });
}

/// An in-memory database holding `count` users at `users/{i}`, written in a single
/// transaction. When `indexed`, the `by_age` index is created first, so every write
/// also pays index maintenance.
pub fn populated(count: usize, indexed: bool) -> (ArborDb, Table) {
    let db = ArborDb::create_in_memory().expect("create in-memory db");
    let table = db.open_table("users").expect("open table");

    if indexed {
        table.create_indexes::<User>("users/*").expect("create indexes");
    }

    let w = begin_write(&table);
    for i in 0..count {
        w.store::<User>(format!("users/{i}"), &User::sample(i))
            .expect("store user");
    }
    w.commit().expect("commit");

    (db, table)
}

/// A fixture for the mutating benches: a [`RING`]-sized table plus the pre-built
/// paths and entities a bench cycles through, so per-iteration work measures the
/// database operation rather than `format!` / `String` allocation.
pub struct Ring {
    pub db:    ArborDb,
    pub table: Table,
    pub paths: Vec<String>,
    pub users: Vec<User>,
}

impl Ring {
    pub fn new(indexed: bool) -> Ring {
        let (db, table) = populated(RING, indexed);
        let paths = (0..RING).map(|i| format!("users/{i}")).collect();
        let users = (0..RING).map(User::sample).collect();

        Ring {
            db,
            table,
            paths,
            users,
        }
    }
}
