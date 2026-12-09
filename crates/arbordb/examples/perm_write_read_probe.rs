//! Does a read through a protected write transaction grow with the size of the value it reads?
//!
//! Times, on one write transaction with no write in between, `get_as` of the middle element of a list of `n` short
//! strings, then `kind` of the same file, on a protected (master) database and on an unprotected one,
//! next to the same reads through one read transaction of the protected database.
//! A protected writer verifies the keyed MAC of every entry it reads out of the engine, a hash of the whole entry:
//! were it to verify the value on every read, a partial read would be linear in the size of the value.
//!
//! Then times the first read of each value in a write transaction, the one that checks it:
//! one transaction reading once each of [`COLD`] values of one string, spread over 16 directories.
//!
//! Run with:
//! `cargo run -p arbordb --features permissions --release --example perm_write_read_probe`

use arbordb::{data::Scalar, ArborDb, Table, Value};

use std::{
    collections::BTreeMap,
    hint::black_box,
    time::{Duration, Instant},
};

/// The list sizes measured, in turn.
const SIZES: [usize; 5] = [1, 256, 1_024, 10_240, 102_400];

/// How many distinct values the cold reads go through, each read once per transaction.
const COLD: usize = 4_096;

/// How many timed cold transactions each cold figure is the median of, after a warm-up one.
const RUNS: usize = 5;

/// A value holding a list of `n` short strings under `items`.
fn list_value(n: usize) -> Value {
    let items = (0..n)
        .map(|i| Value::Leaf(Scalar::Str(format!("item-{i:08}"))))
        .collect();

    Value::Node(BTreeMap::from([(String::from("items"), Value::List(items))]))
}

/// The mean time of `read`, run once to warm up then `reads` times.
fn time(reads: u32, mut read: impl FnMut()) -> Duration {
    read();

    let start = Instant::now();
    for _ in 0..reads {
        read();
    }

    start.elapsed() / reads
}

/// Stores the list of `n` strings at `items/0` in `table`.
fn fill(table: &Table, n: usize) -> arbordb::AdbResult<()> {
    let w = table.write()?;
    w.store_value("items/0", &list_value(n))?;

    w.commit()
}

/// The mean times of `get_as` and `kind` through one write transaction of `table`.
fn writer_reads(table: &Table, at: &str, reads: u32) -> arbordb::AdbResult<(Duration, Duration)> {
    let w = table.write()?;
    let get_as = time(reads, || {
        black_box(w.get_as::<String>("items/0", at).unwrap());
    });
    let kind = time(reads, || {
        black_box(w.kind("items/0").unwrap());
    });

    Ok((get_as, kind))
}

/// The path of the `i`-th value of the cold reads.
fn cold_path(i: usize) -> String {
    format!("cold/d{}/v{i}", i % 16)
}

/// The median time per value of one write transaction of `table` reading each of the [`COLD`] values once.
fn cold_reads(table: &Table) -> arbordb::AdbResult<Duration> {
    let w = table.write()?;
    for i in 0..COLD {
        w.store::<String>(&cold_path(i), &format!("value-{i:08}"))?;
    }
    w.commit()?;

    let paths: Vec<String> = (0..COLD).map(cold_path).collect();
    let mut samples = Vec::with_capacity(RUNS);
    for round in 0..=RUNS {
        let w = table.write()?;
        let start = Instant::now();
        for path in &paths {
            black_box(w.get_as::<String>(path, "")?);
        }

        let elapsed = start.elapsed() / COLD as u32;
        drop(w);

        // The first transaction only warms up.
        if round > 0 {
            samples.push(elapsed);
        }
    }
    samples.sort();

    Ok(samples[samples.len() / 2])
}

fn main() -> arbordb::AdbResult<()> {
    println!("elements | protected WriteTxn get_as, kind | unprotected WriteTxn get_as, kind | ReadTxn get_as, kind");

    for n in SIZES {
        let at = format!("items[{}]", n / 2);
        let reads = if n >= 10_240 { 200 } else { 4_000 };

        // A protected database, opened as its master user.
        let protected = ArborDb::create_in_memory()?.change_password("pw")?;
        let table = protected.open_table("items")?;
        fill(&table, n)?;

        let (write_get_as, write_kind) = writer_reads(&table, &at, reads)?;

        let r = table.read()?;
        let read_get_as = time(reads, || {
            black_box(r.get_as::<String>("items/0", &at).unwrap());
        });
        let read_kind = time(reads, || {
            black_box(r.kind("items/0").unwrap());
        });
        drop(r);

        // The same reads through a write transaction of an unprotected database.
        let plain = ArborDb::create_in_memory()?;
        let plain_table = plain.open_table("items")?;
        fill(&plain_table, n)?;

        let (plain_get_as, plain_kind) = writer_reads(&plain_table, &at, reads)?;

        println!(
            "{n:>8} | {write_get_as:>9.2?} {write_kind:>9.2?} | {plain_get_as:>9.2?} {plain_kind:>9.2?} | \
             {read_get_as:>9.2?} {read_kind:>9.2?}"
        );
    }

    let protected = ArborDb::create_in_memory()?.change_password("pw")?;
    let protected_cold = cold_reads(&protected.open_table("cold")?)?;
    let plain = ArborDb::create_in_memory()?;
    let plain_cold = cold_reads(&plain.open_table("cold")?)?;

    println!("cold first reads, per value: protected {protected_cold:.2?} | unprotected {plain_cold:.2?}");

    Ok(())
}
