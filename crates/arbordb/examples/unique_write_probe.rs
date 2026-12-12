//! What does a unique index cost the writes it may refuse, and the ones it refuses?
//!
//! Times, on a table whose [`USERS`] users an index keys by age,
//! [`ROUNDS`] write transactions of one write per user, each rolled back once timed, after a warm-up one:
//! overwrites and stores of new users through `store`, ages set through the `LeafMut` of a mutable accessor
//! and through its `OptMut`, and stores of an age that another user holds.
//! A write that a unique index may refuse records what it overwrites, to take it back when the index refuses it;
//! a write through an `OptMut` replaces the option in one such write, as a `LeafMut` sets its scalar.
//! The same writes on a table whose index is not unique, which refuses nothing and records nothing,
//! set the baseline: the ratio of the two, taken within one run, holds from run to run.
//!
//! Run with:
//! `cargo run -p arbordb --release --example unique_write_probe`

use arbordb::{
    data::{LeafMut, MapMut, OptMut},
    index::{IndexColumn, IndexDef},
    path::VPath,
    txn::WriteTxn,
    ArborDb,
    Table,
};

use std::{
    collections::BTreeMap,
    time::{Duration, Instant},
};

/// How many users each table holds, each written once per timed transaction.
const USERS: i64 = 1_000;

/// How many transactions each write is timed over, after a warm-up one.
const ROUNDS: u32 = 8;

/// A user: an id, and an age, which the index keys.
type User = BTreeMap<String, i64>;

/// A write timed on each user in turn, given its transaction and the user's id.
type Write = dyn Fn(&WriteTxn, i64);

/// A user identified by `id`, aged `age`.
fn user(id: i64, age: i64) -> User {
    BTreeMap::from([(String::from("id"), id), (String::from("age"), age)])
}

/// The access path of the user identified by `id`.
fn path(id: i64) -> String {
    format!("users/{id}")
}

/// Opens table `name` in `db`, registers an index keying the users by age, unique when `unique`,
/// and commits [`USERS`] users of distinct ages.
fn users(db: &ArborDb, name: &str, unique: bool) -> Table {
    let table = db.open_table(name).unwrap();
    let by_age = IndexDef::new(
        String::from("by_age"),
        String::from("users/*"),
        vec![IndexColumn::asc(VPath::root().child_name("age"))],
        unique,
    );

    table.create_index(&by_age).unwrap();

    let w = table.write().unwrap();
    for id in 0..USERS {
        w.store(path(id), &user(id, id)).unwrap();
    }

    w.commit().unwrap();

    table
}

/// The mean time of `write` on one user, run on each user in turn,
/// over [`ROUNDS`] transactions after a warm-up one, each rolled back once timed.
fn time(table: &Table, write: &Write) -> Duration {
    let mut total = Duration::ZERO;

    for round in 0..=ROUNDS {
        let w = table.write().unwrap();

        let start = Instant::now();
        for id in 0..USERS {
            write(&w, id);
        }

        if round > 0 {
            total += start.elapsed();
        }
    }

    total / (ROUNDS * USERS as u32)
}

fn main() {
    let db = ArborDb::create_in_memory().unwrap();
    let unique = users(&db, "unique", true);
    let plain = users(&db, "plain", false);

    // Each write gives its user an age no other user holds, but the last, which gives it the next user's age:
    // a unique index refuses it, while a plain one lets it overwrite the value.
    let writes: [(&str, &Write); 5] = [
        ("store, overwrite", &|w, id| {
            w.store(path(id), &user(id, id + USERS)).unwrap()
        }),
        ("store, new user", &|w, id| {
            w.store(path(id + USERS), &user(id + USERS, id + USERS)).unwrap()
        }),
        ("LeafMut::set", &|w, id| {
            let user: MapMut<'_, i64> = w.fetch_mut(path(id)).unwrap().unwrap();
            let age: LeafMut<'_, i64> = user.get("age").unwrap().unwrap();

            age.set(&(id + USERS)).unwrap();
        }),
        ("OptMut::set", &|w, id| {
            let user: MapMut<'_, Option<i64>> = w.fetch_mut(path(id)).unwrap().unwrap();
            let age: OptMut<'_, i64> = user.get("age").unwrap().unwrap();

            age.set(Some(&(id + USERS))).unwrap();
        }),
        ("store, age taken", &|w, id| {
            // The unique index refuses it: what the refusal leaves differs between releases, so it goes unchecked.
            let _ = w.store(path(id), &user(id, (id + 1) % USERS));
        }),
    ];

    println!("{:<18} {:>12} {:>12} {:>8}", "write", "unique", "not unique", "ratio");
    for (name, write) in writes {
        let (unique, plain) = (time(&unique, write), time(&plain, write));
        let ratio = unique.as_secs_f64() / plain.as_secs_f64();

        println!("{name:<18} {unique:>12.2?} {plain:>12.2?} {ratio:>8.2}");
    }
}
