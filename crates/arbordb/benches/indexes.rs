//! Index-query benchmarks. The `by_age` index buckets ages into 100 values, so an
//! exact-age lookup returns roughly `DATASET / 100` hits, while an empty prefix
//! scans the whole index — each entity's full value recomposed from its blob,
//! or its key, its path, its columns, or their number alone, told from the index.
//!
//! Run with: `cargo bench -p arbordb --features derive --bench indexes`.

mod common;

use std::hint::black_box;

use criterion::{criterion_group, criterion_main, Criterion, Throughput};

use arbordb::data::Scalar;

use common::{User, DATASET};

fn indexes(c: &mut Criterion) {
    let (_db, table) = common::populated(DATASET, true);
    let r = table.read().expect("read txn");

    let mut group = c.benchmark_group("indexes");

    // A prefix lookup on the leading column, returning many hits (~DATASET / 100),
    // each recomposed into a full `User`.
    group.throughput(Throughput::Elements((DATASET / 100) as u64));
    group.bench_function("find_by_age", |b| {
        b.iter(|| {
            let key = [Scalar::U32(42)];
            let hits: Vec<User> = r.find(black_box("by_age"), black_box(&key)).expect("find");

            black_box(hits)
        })
    });

    // An empty prefix scans the whole index in order, recomposing every entity.
    group.throughput(Throughput::Elements(DATASET as u64));
    group.bench_function("scan_all", |b| {
        b.iter(|| {
            let hits: Vec<User> = r.find(black_box("by_age"), black_box(&[])).expect("find");

            black_box(hits)
        })
    });

    // A range of ten ages, which returns as many hits as ten lookups, then the ten last hits of the whole index.
    group.throughput(Throughput::Elements((DATASET / 10) as u64));
    group.bench_function("range_by_age", |b| {
        b.iter(|| {
            let ages = black_box(Scalar::U32(40)..Scalar::U32(50));
            let hits: Vec<User> = r.query(black_box("by_age")).range(ages).run().expect("range");

            black_box(hits)
        })
    });

    group.throughput(Throughput::Elements(10));
    group.bench_function("last_10", |b| {
        b.iter(|| {
            let query = r.query(black_box("by_age")).reversed().limit(black_box(10));
            let hits: Vec<User> = query.run().expect("limit");

            black_box(hits)
        })
    });

    // The first two queries, run in the ways that load no value.
    for (name, key, hits) in [
        ("by_age", vec![Scalar::U32(42)], DATASET / 100),
        ("all", Vec::new(), DATASET),
    ] {
        let query = || r.query(black_box("by_age")).prefixed(black_box(&key));

        group.throughput(Throughput::Elements(hits as u64));
        group.bench_function(format!("keys_{name}"), |b| {
            b.iter(|| query().run_keys().expect("run keys"))
        });

        group.bench_function(format!("paths_{name}"), |b| {
            b.iter(|| query().run_paths().expect("run paths"))
        });

        group.bench_function(format!("entries_{name}"), |b| {
            b.iter(|| query().run_entries().expect("run entries"))
        });

        group.bench_function(format!("count_{name}"), |b| b.iter(|| query().count().expect("count")));
    }

    group.finish();
}

criterion_group!(benches, indexes);
criterion_main!(benches);
