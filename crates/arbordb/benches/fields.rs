//! Field benchmarks: a list of articles, some fields of which are not stored as their types store them.
//!
//! - `plain`: the type of each field stores it, at its own name;
//! - `flattened`: some of the fields stand in a struct that the article flattens;
//! - `custom`: functions of the application store one of them, and load it (`with`);
//! - `looking`: the function that stores it reads another field first, and those before it are so built in memory.
//!
//! Each of them stores the same object, or one that differs by the type of the price alone:
//!
//! - `store` writes the bytes of each article, and commits;
//! - `load` recomposes each of them.
//!
//! Each commit is made with no durability, as suits a database in memory (see `common::begin_write`).
//!
//! Run with: `cargo bench -p arbordb --features derive --bench fields`.

mod common;

use criterion::{criterion_group, criterion_main, Criterion};

use arbordb::{
    access::{Reader, Writer},
    path::VPath,
    AData,
    AdbResult,
};

use common::{store_and_load, LIST};

/// An article, whose fields are all stored by their types.
#[derive(AData)]
struct Plain {
    title:   String,
    price:   f64,
    stock:   u32,
    created: i64,
    updated: i64,
    author:  String,
}

/// What an article tells of its changes.
#[derive(AData)]
struct Audit {
    created: i64,
    updated: i64,
    author:  String,
}

impl Audit {
    fn sample(i: usize) -> Self {
        Self {
            created: i as i64,
            updated: 2 * i as i64,
            author:  format!("user-{i}"),
        }
    }
}

/// An article that flattens a struct.
#[derive(AData)]
struct Flattened {
    title: String,
    price: f64,
    stock: u32,
    #[arbor(flatten)]
    audit: Audit,
}

/// An article whose price is stored in cents.
#[derive(AData)]
struct Custom {
    title: String,
    #[arbor(with = "cents")]
    price: f64,
    stock: u32,
    #[arbor(flatten)]
    audit: Audit,
}

/// An article whose price is stored in cents, if it has a title.
#[derive(AData)]
struct Looking {
    title: String,
    #[arbor(store_with = "cents::store_titled", load_with = "cents::load")]
    price: f64,
    stock: u32,
    #[arbor(flatten)]
    audit: Audit,
}

/// A price, as a whole number of cents.
mod cents {
    use super::*;

    pub fn store<W: Writer>(price: &f64, writer: &W, at: &VPath) -> AdbResult<()> {
        ((price * 100.0).round() as i64).store(writer, at)
    }

    /// Stores a price of zero where the article has no title.
    pub fn store_titled<W: Writer>(price: &f64, writer: &W, at: &VPath) -> AdbResult<()> {
        let title = String::load(writer, &at.child_name("..").child_name("title"))?;

        store(if title.is_empty() { &0.0 } else { price }, writer, at)
    }

    pub fn load<R: Reader>(reader: &R, at: &VPath) -> AdbResult<f64> {
        Ok(i64::load(reader, at)? as f64 / 100.0)
    }
}

/// Declares, for each of the articles that flatten their audit, a sample of it.
macro_rules! samples {
    ($($article:ident),+) => {$(
        impl $article {
            fn sample(i: usize) -> Self {
                Self {
                    title: format!("article-{i}"),
                    price: i as f64 + 0.25,
                    stock: (i % 50) as u32,
                    audit: Audit::sample(i),
                }
            }
        }
    )+};
}

samples!(Flattened, Custom, Looking);

impl Plain {
    fn sample(i: usize) -> Self {
        let Flattened {
            title,
            price,
            stock,
            audit,
        } = Flattened::sample(i);
        let Audit {
            created,
            updated,
            author,
        } = audit;

        Self {
            title,
            price,
            stock,
            created,
            updated,
            author,
        }
    }
}

fn fields(c: &mut Criterion) {
    let mut group = c.benchmark_group("fields");
    group.throughput(LIST);

    store_and_load(&mut group, "plain", Plain::sample);
    store_and_load(&mut group, "flattened", Flattened::sample);
    store_and_load(&mut group, "custom", Custom::sample);
    store_and_load(&mut group, "looking", Looking::sample);

    group.finish();
}

criterion_group!(benches, fields);
criterion_main!(benches);
