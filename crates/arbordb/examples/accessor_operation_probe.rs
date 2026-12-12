//! What does an operation of a mutable accessor cost, when it stores a whole value?
//!
//! Times, on values holding `n` users, three operations that each store one user through a mutable accessor:
//! `SeqMut::push` onto a list of users, `MapMut::insert` into a map of users, under a name it holds already,
//! and `OptMut::set` of an option beside a map of users.
//! A user is an object of two fields, so storing one takes several writes of the accessor's cursor:
//! the object, then each field, after a removal of what the operation replaces.
//! [`OPERATIONS`] of each on each of [`ROUNDS`] write transactions, each rolled back once timed, after a warm-up one.
//!
//! Run with:
//! `cargo run -p arbordb --release --example accessor_operation_probe`

use arbordb::{
    data::{MapMut, OptMut, SeqMut},
    AdbResult,
    ArborDb,
    Table,
};

use std::{
    collections::BTreeMap,
    time::{Duration, Instant},
};

/// The numbers of users measured, in turn.
const SIZES: [i64; 3] = [1, 1_024, 10_240];

/// How many operations each timed transaction makes.
const OPERATIONS: i64 = 32;

/// How many transactions each operation is timed over, after a warm-up one.
const ROUNDS: i64 = 8;

/// A user: an id and an age.
type User = BTreeMap<String, i64>;

/// The operations of one transaction of `table`, the round-th, returning how long they took.
type Operations = dyn Fn(&Table, i64) -> AdbResult<Duration>;

/// A user identified by `id`.
fn user(id: i64) -> User {
    BTreeMap::from([(String::from("id"), id), (String::from("age"), id % 100)])
}

/// Commits, in `table`, a list of `n` users at `list`, a map of `n` users at `map`,
/// and at `option`, a map of `n` optional users beside the option `lead`, which holds one.
fn seed(table: &Table, n: i64) -> AdbResult<()> {
    let list: Vec<User> = (0..n).map(user).collect();
    let map: BTreeMap<String, User> = (0..n).map(|id| (id.to_string(), user(id))).collect();
    let mut option: BTreeMap<String, Option<User>> = (0..n).map(|id| (id.to_string(), Some(user(id)))).collect();
    option.insert(String::from("lead"), Some(user(n)));

    let w = table.write()?;
    w.store("list", &list)?;
    w.store("map", &map)?;
    w.store("option", &option)?;
    w.commit()
}

/// The mean time of one operation, over [`ROUNDS`] transactions after a warm-up one, each rolled back once timed.
fn time(table: &Table, operations: &Operations) -> AdbResult<Duration> {
    let mut total = Duration::ZERO;

    for round in 0..=ROUNDS {
        let elapsed = operations(table, round)?;

        if round > 0 {
            total += elapsed;
        }
    }

    Ok(total / (ROUNDS * OPERATIONS) as u32)
}

fn main() -> AdbResult<()> {
    let measured: [&Operations; 3] = [
        &|table, round| {
            let w = table.write()?;
            let list: SeqMut<'_, User> = w.fetch_mut("list")?.expect("the list");

            let start = Instant::now();
            for op in 0..OPERATIONS {
                list.push(&user(round * OPERATIONS + op))?;
            }

            Ok(start.elapsed())
        },
        &|table, round| {
            let w = table.write()?;
            let map: MapMut<'_, User> = w.fetch_mut("map")?.expect("the map");

            let start = Instant::now();
            for op in 0..OPERATIONS {
                map.insert("0", &user(round * OPERATIONS + op))?;
            }

            Ok(start.elapsed())
        },
        &|table, round| {
            let w = table.write()?;
            let option: MapMut<'_, Option<User>> = w.fetch_mut("option")?.expect("the option");
            let lead: OptMut<'_, User> = option.get("lead")?.expect("the lead");

            let start = Instant::now();
            for op in 0..OPERATIONS {
                lead.set(Some(&user(round * OPERATIONS + op)))?;
            }

            Ok(start.elapsed())
        },
    ];

    println!(
        "{:>8} | {:>14} | {:>14} | {:>14}",
        "users", "SeqMut::push", "MapMut::insert", "OptMut::set"
    );

    for n in SIZES {
        let db = ArborDb::create_in_memory()?;
        let table = db.open_table("t")?;
        seed(&table, n)?;

        let mut times = Vec::with_capacity(measured.len());
        for operations in measured {
            times.push(time(&table, operations)?);
        }

        println!(
            "{n:>8} | {:>14.2?} | {:>14.2?} | {:>14.2?}",
            times[0], times[1], times[2]
        );
    }

    Ok(())
}
