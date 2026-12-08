//! Does the cost of an operation in a protected write transaction grow with the directory its value sits in?
//!
//! Times whole write transactions, operations and commit, on a protected (master) database and on an unprotected one:
//! `N` edits through `fetch_mut`, `N` overwriting `store`s, and `N` reads through the writer,
//! of values each a single `i64`, spread over 1, 8 or 128 directories under one root directory.
//! A protected writer verifies the keyed MAC of every a-node it reads out of the engine, directories included:
//! were it to verify a directory on every operation that walks through it, the cost of each operation would grow
//! with the number of children of its directory, and the cost of a transaction with its square.
//!
//! Run with (the size is optional, 16 384 by default):
//! `cargo run -p arbordb --features "permissions parallel" --release --example perm_wide_dir_probe [-- SIZE]`

use arbordb::{data::LeafMut, ArborDb, Table};

use std::time::Instant;

/// How many values each transaction edits, overwrites or reads, unless the command line says otherwise.
const SIZE: usize = 16_384;

/// How many directories the values are spread over, in turn.
const LAYOUTS: [usize; 3] = [1, 8, 128];

/// How many timed transactions each figure is the median of, after a warm-up one.
const RUNS: usize = 3;

/// The path of the `i`-th value under `root`, its values spread over `dirs` directories.
fn value_path(root: &str, dirs: usize, i: usize) -> String {
    format!("{root}/d{}/v{i}", i % dirs)
}

/// The median of `samples`, in milliseconds.
fn median(mut samples: Vec<f64>) -> f64 {
    samples.sort_by(|a, b| a.partial_cmp(b).unwrap());

    samples[samples.len() / 2]
}

/// Times `run`, a whole transaction, once to warm up then [`RUNS`] times, and returns the median in milliseconds.
fn timed(mut run: impl FnMut(i64)) -> f64 {
    run(-1);

    median(
        (0..RUNS)
            .map(|round| {
                let start = Instant::now();
                run(round as i64);

                start.elapsed().as_secs_f64() * 1e3
            })
            .collect(),
    )
}

/// One transaction editing every value in place through `fetch_mut`.
fn edits(table: &Table, paths: &[String], round: i64) {
    let w = table.write().expect("begin write");
    for (i, path) in paths.iter().enumerate() {
        let value: LeafMut<'_, i64> = w.fetch_mut(path).expect("fetch_mut").expect("present");
        value.set(&(i as i64 + round)).expect("set");
    }

    w.commit().expect("commit");
}

/// One transaction overwriting every value with `store`.
fn stores(table: &Table, paths: &[String], round: i64) {
    let w = table.write().expect("begin write");
    for (i, path) in paths.iter().enumerate() {
        w.store::<i64>(path, &(i as i64 + round)).expect("store");
    }

    w.commit().expect("commit");
}

/// One transaction reading every value back through the writer.
fn reads(table: &Table, paths: &[String], _round: i64) {
    let w = table.write().expect("begin write");
    for path in paths {
        let value = w.load::<i64>(path).expect("load");
        assert!(value.is_some());
    }

    w.commit().expect("commit");
}

/// The median edit, overwrite and read transaction over `n` values spread over `dirs` directories on `table`.
fn measure(table: &Table, n: usize, dirs: usize) -> (f64, f64, f64) {
    let root = format!("w{dirs}");
    let paths: Vec<String> = (0..n).map(|i| value_path(&root, dirs, i)).collect();

    {
        let w = table.write().expect("begin write");
        for (i, path) in paths.iter().enumerate() {
            w.store::<i64>(path, &(i as i64)).expect("store");
        }

        w.commit().expect("commit");
    }

    let edit = timed(|round| edits(table, &paths, round));
    let store = timed(|round| stores(table, &paths, round));
    let read = timed(|round| reads(table, &paths, round));

    let w = table.write().expect("begin write");
    w.rm(&root).expect("rm");
    w.commit().expect("commit");

    (edit, store, read)
}

fn main() {
    // The Argon2id key derivation behind `change_password` is paid once, here.
    let protected_db = ArborDb::create_in_memory()
        .expect("create db")
        .change_password("probe-secret")
        .expect("promote to master");
    let plain_db = ArborDb::create_in_memory().expect("create db");

    let protected = protected_db.open_table("t").expect("open table");
    let plain = plain_db.open_table("t").expect("open table");

    let n = std::env::args()
        .nth(1)
        .map(|size| size.parse().expect("a transaction size"))
        .unwrap_or(SIZE);

    let parallel = if cfg!(feature = "parallel") { "with" } else { "without" };
    println!("Whole write transactions of {n} values, operations and commit, in ms ({parallel} `parallel`):\n");
    print!("  dirs   children   edits (prot)   stores (prot)   reads (prot)   ");
    println!("edits (plain)   stores (plain)   reads (plain)");

    for dirs in LAYOUTS {
        let (edit, store, read) = measure(&protected, n, dirs);
        let (plain_edit, plain_store, plain_read) = measure(&plain, n, dirs);
        let children = n / dirs;

        print!("  {dirs:>4}   {children:>8}   {edit:>12.1}   {store:>13.1}   {read:>12.1}   ");
        println!("{plain_edit:>13.1}   {plain_store:>14.1}   {plain_read:>13.1}");
    }
}
