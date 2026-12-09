//! Overhead of the `permissions` feature: the same operations on a **protected**
//! database versus an **unprotected** one.
//!
//! A protected write seals a per-value keyed BLAKE3 MAC (over the value bytes and
//! its ACL); a protected read verifies that MAC, checks the ACL, and — because the
//! shared path cache is bypassed for protected databases — re-walks the directory
//! tree each time. Both arms are compiled with `entry-timestamps` (implied by
//! `permissions`), so each already writes and reads the inode side table; the delta
//! therefore isolates the authentication / ACL / MAC layer, not the timestamps.
//!
//! The protected arm acts as the master user (who bypasses ACLs but still pays MAC
//! verification and the cache bypass), so the numbers reflect the mandatory cost of
//! protection, not a denial.
//!
//! `perm_bulk_store_commit` and `perm_cp_commit` time whole transactions,
//! a bulk of fresh stores and a copy of the fixture's subtree,
//! whose protected arm seals every a-node they write at the commit, as one batch:
//! run them with the `parallel` feature as well, which spreads that batch across threads.
//!
//! `perm_wide_dir_edit`, `perm_wide_dir_store` and `perm_wide_dir_read` time whole transactions too,
//! editing in place, overwriting or reading every value of one directory, at two sizes of it.
//! A protected writer verifies that directory, and checks its principal's right on it, once in the transaction,
//! not on every operation walking through it: the throughput of each arm stays flat as the directory grows.
//!
//! `perm_writer_get_list` reads one element of a list, over and over, through one write transaction,
//! at two lengths of the list. A protected writer verifies the MAC of the value, a hash of the whole entry,
//! on its first read in the transaction only: a later read costs the same however long the list.
//!
//! Run with: `cargo bench -p arbordb --features "derive permissions" --bench permissions`
//! (and `--features "derive permissions parallel"` to seal across threads).

mod common;
use common::{ArborUserMut, User, RING};

use arbordb::{
    data::{LeafMut, Scalar},
    ArborDb,
    Table,
    Value,
};
use criterion::{criterion_group, criterion_main, BenchmarkId, Criterion, Throughput};
use std::{
    collections::BTreeMap,
    hint::black_box,
    time::{Duration, Instant},
};

/// How many fresh entities one bulk-store transaction writes.
const BULK: usize = 1_024;

/// How many directories a bulk store spreads its entities over.
const BULK_DIRS: usize = 8;

/// The sizes of the one directory whose every value a wide-directory transaction edits, overwrites or reads.
const WIDE_SIZES: [usize; 2] = [1_024, 8_192];

/// The lengths of the list one element of which a write transaction reads over and over.
const LIST_SIZES: [usize; 2] = [16, 65_536];

/// A wide-directory transaction: it does one operation on every value at the given paths, then commits.
type WideTxn = fn(&Table, &[String], i64);

/// The wide-directory groups, each named after the transaction it times.
const WIDE_TXNS: [(&str, WideTxn); 3] = [
    ("perm_wide_dir_edit", edit_all),
    ("perm_wide_dir_store", store_all),
    ("perm_wide_dir_read", read_all),
];

/// A [`RING`]-sized in-memory fixture, either promoted to a protected (master)
/// database or left unprotected, populated in a single transaction.
struct Fixture {
    // Kept alive for the table's lifetime; the benches drive `table` directly.
    _db:   ArborDb,
    table: Table,
    paths: Vec<String>,
    users: Vec<User>,
}

impl Fixture {
    fn new(protected: bool) -> Fixture {
        let db = ArborDb::create_in_memory().expect("create in-memory db");
        let db = if protected {
            db.change_password("bench-secret").expect("promote to master")
        } else {
            db
        };

        let table = db.open_table("users").expect("open table");
        {
            let w = table.write().expect("begin write");
            for i in 0..RING {
                w.store::<User>(format!("users/{i}"), &User::sample(i))
                    .expect("store user");
            }
            w.commit().expect("commit");
        }

        Fixture {
            _db: db,
            table,
            paths: (0..RING).map(|i| format!("users/{i}")).collect(),
            users: (0..RING).map(User::sample).collect(),
        }
    }

    /// Removes `path` and its subtree in a transaction of its own: the untimed reset between two timed transactions.
    fn remove(&self, path: &str) {
        let w = self.table.write().expect("begin write");
        w.rm(path).expect("rm");
        w.commit().expect("commit");
    }

    /// Stores `i` at the `i`-th of `paths`, in a transaction of its own: the untimed set-up of timed transactions.
    fn seed(&self, paths: &[String]) {
        let w = self.table.write().expect("begin write");
        for (i, path) in paths.iter().enumerate() {
            w.store::<i64>(path, &(i as i64)).expect("store");
        }

        w.commit().expect("commit");
    }
}

/// A value holding a list of `n` short strings under `items`.
fn list_value(n: usize) -> Value {
    let items = (0..n)
        .map(|i| Value::Leaf(Scalar::Str(format!("item-{i:08}"))))
        .collect();

    Value::Node(BTreeMap::from([(String::from("items"), Value::List(items))]))
}

/// Edits in place, through `fetch_mut`, every value at `paths` in one transaction of `table`, then commits.
fn edit_all(table: &Table, paths: &[String], round: i64) {
    let w = table.write().expect("begin write");
    for (i, path) in paths.iter().enumerate() {
        let value: LeafMut<'_, i64> = w.fetch_mut(black_box(path)).expect("fetch_mut").expect("present");
        value.set(black_box(&(i as i64 + round))).expect("set");
    }

    w.commit().expect("commit");
}

/// Overwrites, through `store`, every value at `paths` in one transaction of `table`, then commits.
fn store_all(table: &Table, paths: &[String], round: i64) {
    let w = table.write().expect("begin write");
    for (i, path) in paths.iter().enumerate() {
        w.store::<i64>(black_box(path), black_box(&(i as i64 + round)))
            .expect("store");
    }

    w.commit().expect("commit");
}

/// Reads, through the writer, every value at `paths` in one transaction of `table`, then commits.
fn read_all(table: &Table, paths: &[String], _round: i64) {
    let w = table.write().expect("begin write");
    for path in paths {
        let value: Option<i64> = w.load(black_box(path)).expect("load");
        black_box(value);
    }

    w.commit().expect("commit");
}

fn permissions(c: &mut Criterion) {
    let plain = Fixture::new(false);
    let protected = Fixture::new(true);

    // Store + commit one entity, overwriting an existing key. The protected arm also
    // seals a fresh MAC over the re-encoded blob and its ACL.
    {
        let mut group = c.benchmark_group("perm_store_commit");
        group.throughput(Throughput::Elements(1));

        let mut i = 0usize;
        group.bench_function("unprotected", |b| {
            b.iter(|| {
                let slot = i % RING;
                let w = plain.table.write().expect("begin write");
                w.store::<User>(black_box(&plain.paths[slot]), black_box(&plain.users[slot]))
                    .expect("store");
                w.commit().expect("commit");
                i += 1;
            })
        });

        let mut j = 0usize;
        group.bench_function("protected", |b| {
            b.iter(|| {
                let slot = j % RING;
                let w = protected.table.write().expect("begin write");
                w.store::<User>(black_box(&protected.paths[slot]), black_box(&protected.users[slot]))
                    .expect("store");
                w.commit().expect("commit");
                j += 1;
            })
        });

        group.finish();
    }

    // Overwrite one same-width scalar through the typed accessor (an in-place patch).
    // The protected arm verifies the current blob before patching, then re-seals.
    {
        let mut group = c.benchmark_group("perm_set_field");
        group.throughput(Throughput::Elements(1));

        let mut i = 0usize;
        group.bench_function("unprotected", |b| {
            b.iter(|| {
                let slot = i % RING;
                let w = plain.table.write().expect("begin write");
                w.fetch_mut::<ArborUserMut>(black_box(&plain.paths[slot]))
                    .expect("fetch_mut")
                    .expect("present")
                    .score_mut()
                    .set(black_box(&(i as i64)))
                    .expect("set");
                w.commit().expect("commit");
                i += 1;
            })
        });

        let mut j = 0usize;
        group.bench_function("protected", |b| {
            b.iter(|| {
                let slot = j % RING;
                let w = protected.table.write().expect("begin write");
                w.fetch_mut::<ArborUserMut>(black_box(&protected.paths[slot]))
                    .expect("fetch_mut")
                    .expect("present")
                    .score_mut()
                    .set(black_box(&(j as i64)))
                    .expect("set");
                w.commit().expect("commit");
                j += 1;
            })
        });

        group.finish();
    }

    // Store a bulk of fresh entities in one transaction, then commit.
    // The protected arm stamps each file's ACL as it stores it,
    // and seals every a-node the transaction wrote at the commit, as one batch.
    // The bulk is removed after each timed transaction, untimed, so that each one stores fresh entities.
    {
        let mut group = c.benchmark_group("perm_bulk_store_commit");
        group.throughput(Throughput::Elements(BULK as u64));
        group.sample_size(20);

        let paths: Vec<String> = (0..BULK).map(|i| format!("bulk/d{}/{i}", i % BULK_DIRS)).collect();

        for (name, fixture) in [("unprotected", &plain), ("protected", &protected)] {
            group.bench_function(name, |b| {
                b.iter_custom(|iters| {
                    let mut elapsed = Duration::ZERO;
                    for _ in 0..iters {
                        let start = Instant::now();

                        let w = fixture.table.write().expect("begin write");
                        for (i, path) in paths.iter().enumerate() {
                            w.store::<User>(black_box(path), black_box(&fixture.users[i % RING]))
                                .expect("store");
                        }

                        w.commit().expect("commit");
                        elapsed += start.elapsed();

                        fixture.remove("bulk");
                    }

                    elapsed
                })
            });
        }

        group.finish();
    }

    // Copy the fixture's whole subtree in one transaction, then commit. The protected arm verifies each source file,
    // writes its copy under a fresh key, and seals every copied a-node at the commit, as one batch.
    // The copy is removed after each timed transaction, untimed.
    {
        let mut group = c.benchmark_group("perm_cp_commit");
        group.throughput(Throughput::Elements(RING as u64));
        group.sample_size(20);

        for (name, fixture) in [("unprotected", &plain), ("protected", &protected)] {
            group.bench_function(name, |b| {
                b.iter_custom(|iters| {
                    let mut elapsed = Duration::ZERO;
                    for _ in 0..iters {
                        let start = Instant::now();

                        let w = fixture.table.write().expect("begin write");
                        w.cp(black_box("users"), black_box("copy")).expect("cp");
                        w.commit().expect("commit");
                        elapsed += start.elapsed();

                        fixture.remove("copy");
                    }

                    elapsed
                })
            });
        }

        group.finish();
    }

    // Edit in place, overwrite or read every value of one directory in one transaction, then commit,
    // the directory holding a thousand values, then eight times as many. The protected arm verifies the directory,
    // and checks its master's right on it, once in the transaction: an operation costs the same in either.
    // The directory is seeded before each arm, untimed, and removed after it.
    for (name, txn) in WIDE_TXNS {
        let mut group = c.benchmark_group(name);
        group.sample_size(10);

        for size in WIDE_SIZES {
            group.throughput(Throughput::Elements(size as u64));

            let paths: Vec<String> = (0..size).map(|i| format!("wide/v{i}")).collect();
            for (arm, fixture) in [("unprotected", &plain), ("protected", &protected)] {
                fixture.seed(&paths);

                let mut round = 0i64;
                group.bench_with_input(BenchmarkId::new(arm, size), &paths, |b, paths| {
                    b.iter(|| {
                        round += 1;
                        txn(&fixture.table, paths, round)
                    })
                });

                fixture.remove("wide");
            }
        }

        group.finish();
    }

    // Recompose a whole entity. The protected arm walks the path with ACL + MAC
    // checks (no path cache) and verifies the value blob before decoding.
    {
        let mut group = c.benchmark_group("perm_load_entity");
        group.throughput(Throughput::Elements(1));
        let slot = RING / 2;

        let pr = plain.table.read().expect("read txn");
        group.bench_function("unprotected", |b| {
            b.iter(|| {
                let u: Option<User> = pr.load(black_box(&plain.paths[slot])).expect("load");

                black_box(u)
            })
        });

        let sr = protected.table.read().expect("read txn");
        group.bench_function("protected", |b| {
            b.iter(|| {
                let u: Option<User> = sr.load(black_box(&protected.paths[slot])).expect("load");

                black_box(u)
            })
        });

        group.finish();
    }

    // Read one scalar leaf. The protected arm still pays the full path walk and MAC
    // verification even though only one field is returned.
    {
        let mut group = c.benchmark_group("perm_get_one_field");
        group.throughput(Throughput::Elements(1));
        let slot = RING / 2;

        let pr = plain.table.read().expect("read txn");
        group.bench_function("unprotected", |b| {
            b.iter(|| {
                let v: Option<u32> = pr.get_as(black_box(&plain.paths[slot]), black_box("age")).expect("get");

                black_box(v)
            })
        });

        let sr = protected.table.read().expect("read txn");
        group.bench_function("protected", |b| {
            b.iter(|| {
                let v: Option<u32> = sr
                    .get_as(black_box(&protected.paths[slot]), black_box("age"))
                    .expect("get");

                black_box(v)
            })
        });

        group.finish();
    }

    // Read the middle element of a list through one write transaction, over and over, the list holding sixteen
    // strings, then 65 536. The protected arm verifies the MAC of the whole value on the first read only:
    // a read costs the same at either length, in either arm. The list is stored before each arm and removed after it.
    {
        let mut group = c.benchmark_group("perm_writer_get_list");
        group.throughput(Throughput::Elements(1));

        for size in LIST_SIZES {
            let at = format!("items[{}]", size / 2);
            for (arm, fixture) in [("unprotected", &plain), ("protected", &protected)] {
                let w = fixture.table.write().expect("begin write");
                w.store_value("list/0", &list_value(size)).expect("store list");
                w.commit().expect("commit");

                let w = fixture.table.write().expect("begin write");
                group.bench_with_input(BenchmarkId::new(arm, size), &at, |b, at| {
                    b.iter(|| {
                        let v: Option<String> = w.get_as(black_box("list/0"), black_box(at.as_str())).expect("get");

                        black_box(v)
                    })
                });
                drop(w);

                fixture.remove("list");
            }
        }

        group.finish();
    }

    // Recompose a whole entity from a FRESH read transaction each iteration — the
    // per-snapshot memo starts empty every time, so this exercises the *shared*
    // (generation-keyed) blob and inode-bytes caches, not the per-txn memo. It is the
    // "one read per transaction" pattern the comparison harness uses.
    {
        let mut group = c.benchmark_group("perm_load_fresh_txn");
        group.throughput(Throughput::Elements(1));
        let slot = RING / 2;

        group.bench_function("unprotected", |b| {
            b.iter(|| {
                let r = plain.table.read().expect("read txn");
                let u: Option<User> = r.load(black_box(&plain.paths[slot])).expect("load");

                black_box(u)
            })
        });

        group.bench_function("protected", |b| {
            b.iter(|| {
                let r = protected.table.read().expect("read txn");
                let u: Option<User> = r.load(black_box(&protected.paths[slot])).expect("load");

                black_box(u)
            })
        });

        group.finish();
    }
}

criterion_group!(benches, permissions);
criterion_main!(benches);
