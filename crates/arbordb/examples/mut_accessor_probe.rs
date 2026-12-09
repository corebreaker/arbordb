//! Does a read through a mutable accessor grow with the size of the value it reads?
//!
//! Times, on one write transaction with no write in between, reads of a value holding a list of `n` short strings:
//! the middle element through `WriteTxn::get_as`, then through the `LeafMut` a `MapMut` from `fetch_mut` opens on it,
//! the length of the list through its `SeqMut`, and the presence test of `MapMut::get`.
//! Were each read through the accessor to decode the value whole, it would be linear in its size.
//!
//! Then times the structural writes through the accessor: `MapMut::remove` of a name the value does not hold,
//! which changes nothing, and `SeqMut::push` of a string, which re-encodes the value whatever its reads cost:
//! [`PUSHES`] of them on each of [`ROUNDS`] transactions, each rolled back once timed.
//!
//! Run with:
//! `cargo run -p arbordb --release --example mut_accessor_probe`

use arbordb::{
    data::{LeafMut, MapMut, Scalar, SeqMut},
    AdbResult,
    ArborDb,
    Table,
    Value,
};

use std::{
    collections::BTreeMap,
    hint::black_box,
    time::{Duration, Instant},
};

/// The list sizes measured, in turn.
const SIZES: [usize; 5] = [1, 256, 1_024, 10_240, 102_400];

/// How long each read is repeated for, at the least.
const BUDGET: Duration = Duration::from_millis(200);

/// How many times each read is repeated, at the least.
const MIN_RUNS: u32 = 16;

/// How many strings each timed transaction pushes onto the list.
const PUSHES: u32 = 32;

/// How many transactions the pushes are timed over, after a warm-up one.
const ROUNDS: u32 = 4;

/// A value holding a list of `n` short strings under `items`.
fn list_value(n: usize) -> Value {
    let items = (0..n)
        .map(|i| Value::Leaf(Scalar::Str(format!("item-{i:08}"))))
        .collect();

    Value::Node(BTreeMap::from([(String::from("items"), Value::List(items))]))
}

/// The mean time of `op`, run once to warm up, then over and over for at least [`BUDGET`] and [`MIN_RUNS`] times.
fn time(mut op: impl FnMut()) -> Duration {
    op();

    let start = Instant::now();
    let mut runs = 0;
    while runs < MIN_RUNS || start.elapsed() < BUDGET {
        op();
        runs += 1;
    }

    start.elapsed() / runs
}

/// The mean time of one push of a string onto the list of the value `items/0` of `table`,
/// [`PUSHES`] of them on each of [`ROUNDS`] transactions, each rolled back once timed.
fn time_pushes(table: &Table) -> AdbResult<Duration> {
    let pushed = String::from("pushed");

    let mut elapsed = Duration::ZERO;
    for round in 0..=ROUNDS {
        let w = table.write()?;
        let map: MapMut<'_, Vec<String>> = w.fetch_mut("items/0")?.expect("items/0");
        let seq: SeqMut<'_, String> = map.get("items")?.expect("items");

        let start = Instant::now();
        for _ in 0..PUSHES {
            seq.push(&pushed)?;
        }

        // The first transaction only warms up.
        if round > 0 {
            elapsed += start.elapsed();
        }
    }

    Ok(elapsed / (ROUNDS * PUSHES))
}

fn main() -> AdbResult<()> {
    println!(
        "elements | WriteTxn get_as | LeafMut get | SeqMut len | MapMut get | MapMut remove (absent) | SeqMut push"
    );

    for n in SIZES {
        let db = ArborDb::create_in_memory()?;
        let table = db.open_table("items")?;

        let w = table.write()?;
        w.store_value("items/0", &list_value(n))?;
        w.commit()?;

        let at = format!("items[{}]", n / 2);

        let w = table.write()?;
        let get_as = time(|| {
            black_box(w.get_as::<String>("items/0", &at).unwrap());
        });

        let map: MapMut<'_, Vec<String>> = w.fetch_mut("items/0")?.expect("items/0");
        let seq: SeqMut<'_, String> = map.get("items")?.expect("items");
        let leaf: LeafMut<'_, String> = seq.get(n / 2)?.expect("element");

        let leaf_get = time(|| {
            black_box(leaf.get().unwrap());
        });
        let seq_len = time(|| {
            black_box(seq.len().unwrap());
        });
        let map_get = time(|| {
            black_box(map.get("items").unwrap());
        });
        let remove_absent = time(|| {
            black_box(map.remove("absent").unwrap());
        });

        drop((leaf, seq, map));
        drop(w);

        let push = time_pushes(&table)?;

        println!(
            "{n:>8} | {get_as:>15.2?} | {leaf_get:>11.2?} | {seq_len:>10.2?} | {map_get:>10.2?} | \
             {remove_absent:>22.2?} | {push:>11.2?}"
        );
    }

    Ok(())
}
