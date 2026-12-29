//! A warm-loop probe: how much does relaxing durability speed up a burst of small
//! one-store-per-commit transactions? Contrasts the default [`Durability::Immediate`]
//! against [`Durability::None`], in a file, where a durable commit waits for the disk,
//! then in memory, where it only writes down what the engine would need after a crash.
//! Isolates the commit by overwriting one fixed path, so each transaction does
//! near-constant work and the commit dominates.

use std::{collections::BTreeMap, time::Instant};

use arbordb::{data::Scalar, ArborDb, Durability, Value};

/// The transactions that each run times.
const COMMITS: i64 = 3_000;

/// A tiny fixed-width record, so the overwrite patches in place and the per-txn
/// work stays near-constant (the commit is what we are measuring).
fn record(i: i64) -> Value {
    Value::Node(BTreeMap::from([(String::from("n"), Value::Leaf(Scalar::I64(i)))]))
}

/// Times [`COMMITS`] one-store-per-commit transactions of `db` at `durability`, in milliseconds.
fn run(db: &ArborDb, durability: Durability) -> f64 {
    let table = db.open_table("t").unwrap();

    let start = Instant::now();
    for i in 0..COMMITS {
        let w = table.write().unwrap().with_durability(durability);
        w.store_value("item", &record(i)).unwrap();
        w.commit().unwrap();
    }

    start.elapsed().as_secs_f64() * 1e3
}

/// The same run in a file of its own, removed once it is over.
fn run_in_file(durability: Durability) -> f64 {
    let path = std::env::temp_dir().join(format!("adb_durability_{durability:?}.adb"));
    let _ = std::fs::remove_file(&path);

    let db = ArborDb::create(&path).unwrap();
    let ms = run(&db, durability);

    drop(db);
    let _ = std::fs::remove_file(&path);

    ms
}

/// Reports what `run` takes at each level, on a fresh database per level, so that neither warms the other.
fn report(backend: &str, run: impl Fn(Durability) -> f64) {
    let immediate = run(Durability::Immediate);
    let none = run(Durability::None);

    println!("{COMMITS} one-store-per-commit transactions, {backend}:");
    println!("  Immediate (default): {immediate:>8.1} ms");
    println!("  None (relaxed):      {none:>8.1} ms");
    println!(
        "  speedup:             {:>8.1}x",
        immediate / none.max(f64::MIN_POSITIVE)
    );
}

fn main() {
    report("in a file", run_in_file);
    report("in memory", |durability| {
        run(&ArborDb::create_in_memory().unwrap(), durability)
    });
}
