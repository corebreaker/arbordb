//! How much of a protected write transaction does sealing take, and how much does `parallel` win back?
//!
//! Times whole write transactions, writes and commit, on a protected (master) database and on an unprotected one:
//! `N` edits through `fetch_mut`, `N` fresh `store`s, and a `cp` of a subtree of `N` files,
//! each value a single `i64` spread over 8 directories. Run it with and without `parallel` to compare:
//! on a protected database every a-node written is sealed with a keyed MAC and an Ed25519 signature,
//! and `parallel` spreads the seals a commit makes as one batch across threads.
//! With `indexed`, every value is indexed, so no write is buffered and each one writes straight to the engine.
//!
//! Run with (the sizes are optional, 256, 1 024 and 4 096 by default):
//! `cargo run -p arbordb --features "permissions" --release --example perm_batch_seal_probe [-- [indexed] SIZE...]`
//! `cargo run -p arbordb --features "permissions parallel" --release --example perm_batch_seal_probe [-- ...]`

use arbordb::{
    data::LeafMut,
    index::{IndexColumn, IndexDef},
    path::VPath,
    ArborDb,
    Table,
};

use std::time::Instant;

/// The transaction sizes swept.
const SIZES: [usize; 3] = [256, 1_024, 4_096];

/// How many directories the values are spread over.
const DIRS: usize = 8;

/// How many timed runs each figure is the median of: fewer for the largest size, whose runs are long.
fn runs(n: usize) -> usize {
    if n >= 4_096 { 5 } else { 11 }
}

/// The path of the `i`-th value under `root`.
fn value_path(root: &str, i: usize) -> String {
    format!("{root}/d{}/v{i}", i % DIRS)
}

/// The median of `samples`, in milliseconds.
fn median(mut samples: Vec<f64>) -> f64 {
    samples.sort_by(|a, b| a.partial_cmp(b).unwrap());

    samples[samples.len() / 2]
}

/// Stores the values `0..n` under `root`, in one transaction.
fn populate(table: &Table, root: &str, n: usize) {
    let w = table.write().expect("begin write");
    for i in 0..n {
        w.store::<i64>(value_path(root, i), &(i as i64)).expect("store");
    }

    w.commit().expect("commit");
}

/// Removes `root` and its subtree, in one transaction.
fn remove(table: &Table, root: &str) {
    let w = table.write().expect("begin write");
    w.rm(root).expect("rm");
    w.commit().expect("commit");
}

/// One transaction editing every value under `root` in place through `fetch_mut`, timed in milliseconds.
fn edits(table: &Table, paths: &[String], round: i64) -> f64 {
    let start = Instant::now();

    let w = table.write().expect("begin write");
    for (i, path) in paths.iter().enumerate() {
        let value: LeafMut<'_, i64> = w.fetch_mut(path).expect("fetch_mut").expect("present");
        value.set(&(i as i64 + round)).expect("set");
    }

    w.commit().expect("commit");

    start.elapsed().as_secs_f64() * 1e3
}

/// One transaction storing `n` fresh values under `root`, timed in milliseconds.
fn stores(table: &Table, paths: &[String]) -> f64 {
    let start = Instant::now();

    let w = table.write().expect("begin write");
    for (i, path) in paths.iter().enumerate() {
        w.store::<i64>(path, &(i as i64)).expect("store");
    }

    w.commit().expect("commit");

    start.elapsed().as_secs_f64() * 1e3
}

/// One transaction copying the subtree `src` to `dst`, timed in milliseconds.
fn copy(table: &Table, src: &str, dst: &str) -> f64 {
    let start = Instant::now();

    let w = table.write().expect("begin write");
    w.cp(src, dst).expect("cp");
    w.commit().expect("commit");

    start.elapsed().as_secs_f64() * 1e3
}

/// The median edit, store, and copy transaction of `n` values on `table`.
fn measure(table: &Table, n: usize, tag: &str) -> (f64, f64, f64) {
    let runs = runs(n);

    // Edits: the same `n` values, edited once per run (after a warm-up run).
    let edit_root = format!("edit{tag}{n}");
    populate(table, &edit_root, n);

    let edit_paths: Vec<String> = (0..n).map(|i| value_path(&edit_root, i)).collect();
    edits(table, &edit_paths, -1);

    let edit = median((0..runs).map(|run| edits(table, &edit_paths, run as i64)).collect());
    remove(table, &edit_root);

    // Fresh stores: `n` new values per run, under a root removed (untimed) once timed.
    let store = median(
        (0..=runs)
            .map(|run| {
                let root = format!("store{tag}{n}-{run}");
                let paths: Vec<String> = (0..n).map(|i| value_path(&root, i)).collect();
                let ms = stores(table, &paths);
                remove(table, &root);

                ms
            })
            .skip(1)
            .collect(),
    );

    // Copies: one subtree of `n` values, copied to a new root per run, removed (untimed) once timed.
    let src = format!("src{tag}{n}");
    populate(table, &src, n);

    let cp = median(
        (0..=runs)
            .map(|run| {
                let dst = format!("copy{tag}{n}-{run}");
                let ms = copy(table, &src, &dst);
                remove(table, &dst);

                ms
            })
            .skip(1)
            .collect(),
    );

    remove(table, &src);

    (edit, store, cp)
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

    let (flags, sizes): (Vec<String>, Vec<String>) = std::env::args().skip(1).partition(|arg| arg == "indexed");
    let sizes: Vec<usize> = sizes
        .iter()
        .map(|size| size.parse().expect("a transaction size"))
        .collect();
    let sizes = if sizes.is_empty() { SIZES.to_vec() } else { sizes };

    // Every value sits three levels down, and its index column is the value itself.
    let indexed = !flags.is_empty();
    if indexed {
        let def = IndexDef::new(
            String::from("by_value"),
            String::from("*/*/*"),
            vec![IndexColumn::asc(VPath::root())],
            false,
        );

        protected.create_index(&def).expect("create index");
        plain.create_index(&def).expect("create index");
    }

    let parallel = if cfg!(feature = "parallel") { "with" } else { "without" };
    let indexed = if indexed { ", every value indexed" } else { "" };
    println!("Whole write transactions, writes and commit, in ms ({parallel} `parallel`{indexed}):\n");
    println!("      N   edits (prot)   edits (plain)   stores (prot)   stores (plain)   cp (prot)   cp (plain)");

    for n in sizes {
        let (edit, store, cp) = measure(&protected, n, "p");
        let (plain_edit, plain_store, plain_cp) = measure(&plain, n, "q");

        print!("  {n:>5}   {edit:>12.2}   {plain_edit:>13.2}   ");
        println!("{store:>13.2}   {plain_store:>14.2}   {cp:>9.2}   {plain_cp:>10.2}");
    }
}
