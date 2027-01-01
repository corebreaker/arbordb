//! Enum benchmarks: a list of events, each a variant of a derived enum, under each representation.
//!
//! An event is stored with its tag around what it holds (external), beside it (internal, adjacent),
//! or with no tag (untagged): each representation writes other vnodes for the same events, and reads them back.
//!
//! - `store` writes the bytes of each event, straight from the enum, and commits;
//! - `load` recomposes each of them: the variant that its tag names, or the first one that loads.
//!
//! `delegated` does both for a type stored as another one (`into`), here an integer, which it is first converted to.
//!
//! Each commit is made with no durability, as suits a database in memory (see `common::begin_write`).
//!
//! Run with: `cargo bench -p arbordb --features derive --bench enums`.

mod common;

use criterion::{criterion_group, criterion_main, Criterion};

use arbordb::AData;

use common::{store_and_load, LIST};

/// Declares the same enum under each representation, in a module of its own.
macro_rules! events {
    ($($representation:ident $(#[$attribute:meta])?;)+) => {$(
        mod $representation {
            use arbordb::AData;

            /// An event, whose variants take each shape.
            #[derive(AData)]
            $(#[$attribute])?
            pub enum Event {
                Idle,
                Counted(u64),
                Moved(i64, i64),
                Resized { width: i64, height: i64 },
            }

            impl Event {
                /// A deterministic sample: each variant in turn.
                pub fn sample(i: usize) -> Self {
                    let n = i as i64;

                    match i % 4 {
                        0 => Self::Idle,
                        1 => Self::Counted(i as u64),
                        2 => Self::Moved(n, -n),
                        _ => Self::Resized {
                            width:  n,
                            height: 2 * n,
                        },
                    }
                }
            }
        }
    )+};
}

events! {
    external;
    internal #[arbor(tag = "kind")];
    adjacent #[arbor(tag = "kind", content = "of")];
    untagged #[arbor(untagged)];
}

/// A level, stored as the integer that it holds.
#[derive(AData, Clone)]
#[arbor(from = "u64", into = "u64")]
struct Level(u64);

impl From<u64> for Level {
    fn from(level: u64) -> Self {
        Self(level)
    }
}

impl From<Level> for u64 {
    fn from(level: Level) -> Self {
        level.0
    }
}

fn enums(c: &mut Criterion) {
    let mut group = c.benchmark_group("enums");
    group.throughput(LIST);

    store_and_load(&mut group, "external", external::Event::sample);
    store_and_load(&mut group, "internal", internal::Event::sample);
    store_and_load(&mut group, "adjacent", adjacent::Event::sample);
    store_and_load(&mut group, "untagged", untagged::Event::sample);
    store_and_load(&mut group, "delegated", |i| Level(i as u64));

    group.finish();
}

criterion_group!(benches, enums);
criterion_main!(benches);
