//! Read benchmarks — ArborDb's headline path. A whole value is one blob, so the
//! contrast is between recomposing the entire entity and touching a single field:
//!
//! - `load_entity` — decode every field back into the typed struct;
//! - `get_one_field` — read one scalar leaf straight from the blob, zero-copy;
//! - `accessor_one_field` — the same single field through the typed read accessor.
//!
//! Those reuse one long-lived snapshot, so after the first iteration every read is
//! **warm**: the path and the entry come out of the table's caches. Two variants open a
//! new snapshot per read instead:
//!
//! - `get_one_field_new_snapshot` — with no commit in between, so the caches stay warm and only the snapshot's opening
//!   is added;
//! - `get_one_field_cold` — right after a commit (untimed), which retires the caches: the first read of a value after
//!   any write walks the path and reads the entry from the engine's page.
//!
//! A last variant reads through a write transaction, which never uses the caches:
//!
//! - `get_one_field_write_txn` — every read walks the path and borrows the entry in place from the engine's page,
//!   exactly as a cold read does, but on a transaction already open.
//!
//! The listings read the kind of each of the 2 000 children of `users`,
//! so their throughput counts the children listed:
//!
//! - `ls` — on the long-lived snapshot, whose caches hold the path, the directory and the kind of every child;
//! - `ls_cold` — on a new snapshot right after a commit (untimed), as `get_one_field_cold` reads;
//! - `ls_write_txn` — through a write transaction, which never uses the caches.
//!
//! A cold listing reads the tag at the head of each child's entry in place, out of the engine's page,
//! and caches that child's kind alone, never its entry; a write transaction reads each tag in place too.
//!
//! Run with: `cargo bench -p arbordb --features derive --bench reads`.

mod common;

use std::{
    hint::black_box,
    time::{Duration, Instant},
};

use criterion::{criterion_group, criterion_main, Criterion, Throughput};

use arbordb::{txn::ReadTxn, Table};

use common::{begin_write, ArborUser, User, DATASET};

/// The time `read` takes over `iters` new snapshots of `table`, each opened right after a commit.
/// The commit — an unrelated write, untimed — retires the table's caches, so every read is cold.
fn cold_reads(table: &Table, iters: u64, read: impl Fn(&ReadTxn)) -> Duration {
    let mut elapsed = Duration::ZERO;
    for i in 0..iters {
        let w = begin_write(table);
        w.store::<User>("bump", &User::sample(i as usize)).expect("store");
        w.commit().expect("commit");

        let start = Instant::now();
        let r = table.read().expect("read txn");
        read(&r);
        drop(r);
        elapsed += start.elapsed();
    }

    elapsed
}

fn reads(c: &mut Criterion) {
    let (_db, table) = common::populated(DATASET, false);
    let r = table.read().expect("read txn");

    let mid = DATASET / 2;
    let entity = format!("users/{mid}");
    let missing = format!("users/{}", DATASET + 1);

    let mut group = c.benchmark_group("reads");
    group.throughput(Throughput::Elements(1));

    // One scalar leaf read straight out of the blob — no sibling field is decoded.
    group.bench_function("get_one_field", |b| {
        b.iter(|| {
            let v: Option<u32> = r.get_as(black_box(&entity), black_box("age")).expect("get");

            black_box(v)
        })
    });

    // A presence test that resolves nothing (the absent-path fast exit).
    group.bench_function("kind_missing", |b| {
        b.iter(|| black_box(r.kind(black_box(&missing)).expect("kind")))
    });

    // Full entity recomposition: every field is resolved and decoded.
    group.bench_function("load_entity", |b| {
        b.iter(|| {
            let u: Option<User> = r.load(black_box(&entity)).expect("load");

            black_box(u)
        })
    });

    // One field through the typed read accessor: only that leaf is walked and
    // decoded — the rest of the blob is never visited.
    group.bench_function("accessor_one_field", |b| {
        b.iter(|| {
            let acc: ArborUser<'static> = r.fetch(black_box(&entity)).expect("fetch").expect("present");

            black_box(acc.age().get().expect("age"))
        })
    });

    // One field on a new snapshot per read, with warm caches: the snapshot's opening
    // is the only cost added to `get_one_field`.
    group.bench_function("get_one_field_new_snapshot", |b| {
        b.iter(|| {
            let r = table.read().expect("read txn");
            let v: Option<u32> = r.get_as(black_box(&entity), black_box("age")).expect("get");

            black_box(v)
        })
    });

    // One field on a new snapshot right after a commit — the first read of a value
    // after any write. A database of its own takes the commits, so the snapshot the
    // warm benches share keeps its caches.
    let (_cold_db, cold) = common::populated(DATASET, false);
    group.bench_function("get_one_field_cold", |b| {
        b.iter_custom(|iters| {
            cold_reads(&cold, iters, |r| {
                let v: Option<u32> = r.get_as(black_box(&entity), black_box("age")).expect("get");

                black_box(v);
            })
        })
    });

    // One field through a write transaction, which reads its own state without the caches.
    // Nothing is written: dropping it at the end of each sample rolls it back.
    group.bench_function("get_one_field_write_txn", |b| {
        let w = table.write().expect("write txn");

        b.iter(|| {
            let v: Option<u32> = w.get_as(black_box(&entity), black_box("age")).expect("get");

            black_box(v)
        })
    });

    // Each listing reads the kind of every child of `users`.
    group.throughput(Throughput::Elements(DATASET as u64));

    // A listing on the long-lived snapshot, whose caches hold the path, the directory and the kind of every child.
    group.bench_function("ls", |b| b.iter(|| black_box(r.ls(black_box("users")).expect("ls"))));

    // The same listing on a new snapshot right after a commit: the first listing after any write.
    group.bench_function("ls_cold", |b| {
        b.iter_custom(|iters| {
            cold_reads(&cold, iters, |r| {
                black_box(r.ls(black_box("users")).expect("ls"));
            })
        })
    });

    // The same listing through a write transaction, which never uses the caches.
    group.bench_function("ls_write_txn", |b| {
        let w = table.write().expect("write txn");

        b.iter(|| black_box(w.ls(black_box("users")).expect("ls")))
    });

    group.finish();
}

criterion_group!(benches, reads);
criterion_main!(benches);
