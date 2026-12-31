//! ArborDb — a typed, transactional, indexed document store shaped like a virtual
//! filesystem.
//!
//! A table is a tree of **directories** and **files**. A *file* is one [`Value`] —
//! a tree of objects, lists and scalar leaves — serialized into a **single blob**
//! and navigated **zero-copy**: a dedicated codec reads a field in place, without
//! decoding the rest — straight out of the engine's page bytes, or out of the
//! table's cached copy of a small value. A *directory* maps child
//! names to child **arbor-nodes** (*a-nodes* for short). Every arbor-node — file
//! or directory — has an opaque, stable [`AKey`] identity that survives renames
//! and moves.
//!
//! An a-node is addressed by an [`APath`](path::APath), a filesystem-like path of
//! names (`users/alice`), and read by its key too; navigation *inside* a file's value, down to a scalar
//! leaf, uses a [`VPath`](path::VPath) (names plus list indices). The underlying
//! storage engine is an implementation detail, never exposed in the public API.
//!
//! # What's here
//!
//! - A filesystem API on a [`Table`]'s transactions: `ls` / `mv` (a relink, which preserves identities) / `cp` (deep
//!   copy) / `mkdir` / `rm`, plus `store` / `load` / `get` / `kind`.
//! - Reads by the [key](AKey) of a file or of a directory, in place of its path: they find it wherever it was moved.
//! - Concurrent [reads](txn::ReadTxn) and a single serialized [writer](txn::WriteTxn); snapshot-consistent reads,
//!   durable-on-commit writes.
//! - Tables [renamed](ArborDb::rename_table) at the cost of one short record, however large they are, and
//!   [deleted](ArborDb::delete_table) with all that they hold.
//! - [Links](FKey) from a value to another one, of its table or of any other: each read takes one in place of a path,
//!   and finds that value wherever it was moved.
//! - A [compaction](ArborDb::compact) of the database file, which gives its free space back to the system.
//! - The dynamic [`Value`] document type, and the typed [`AData`] trait, with `#[derive(AData)]` (behind the `derive`
//!   feature) and its Serde-style `#[arbor(...)]` attributes. The scalars implement it, and so do the types of the
//!   standard library that hold data: its collections, its pointers, its ranges, its times, its addresses, its paths,
//!   `Option` and `Result`. So does [`Value`], for a field of any shape.
//! - A [value in memory](access::MemTree), on which an [`AData`] written by hand is tested with no database.
//! - Named, composite, optionally-unique [secondary indexes](index) with an order-preserving key encoding, declared
//!   with `#[arbor(index(...))]` or built with [`Table::create_index`], queried with
//!   [`ReadTxn::find`](txn::ReadTxn::find), or with [`ReadTxn::query`](txn::ReadTxn::query), which takes a range and a
//!   limit too, and tells the paths of the values, or their number, with none of them loaded, and checked against the
//!   data with [`Table::check_index`].
//! - [Rooted views](txn::RootedRead) that make every path relative to a fixed root.
//! - Read-only [JSON / YAML export](export) of a stored value or an in-memory [`Value`] subtree, rendered by a
//!   hand-written, dependency-free writer.
//! - Optional per-a-node `created` / `modified` / `accessed` timestamps (`entry-timestamps`), and user/password
//!   authentication with per-a-node ACLs and MAC + signature tamper detection, verified even for a guest
//!   (`permissions`), with large batches of seals spread across threads (`parallel`).
//! - An optional big-number scalar/data feature matrix (`bignum`).
//!
//! # Quick start
//!
//! ```
//! use std::collections::BTreeMap;
//!
//! use arbordb::{data::Scalar, ArborDb, Value};
//!
//! # fn main() -> arbordb::AdbResult<()> {
//! let db = ArborDb::create_in_memory()?;
//! let users = db.open_table("users")?;
//!
//! // Writes are transactional: stage, then commit.
//! let w = users.write()?;
//! w.store_value(
//!     "alice",
//!     &Value::Node(BTreeMap::from([(
//!         String::from("age"),
//!         Value::Leaf(Scalar::I64(30)),
//!     )])),
//! )?;
//! w.commit()?;
//!
//! // Reads see committed data; a field is reached by its intra-value path.
//! let r = users.read()?;
//! assert_eq!(r.get_as::<i64>("alice", "age")?, Some(30));
//! # Ok(())
//! # }
//! ```

mod cache;
mod codec;
mod constants;
mod db;
mod durability;
mod engine;
mod error;
mod fkey;
mod key;
mod net;
mod table;
mod tables;
mod time;
mod value;
mod vnode;

#[cfg(feature = "permissions")]
mod crypto;

// Only sealing a-nodes under `permissions` has batches worth spreading across threads.
#[cfg(all(feature = "parallel", feature = "permissions"))]
mod parallel;

#[cfg(feature = "serde")]
mod serde;

pub mod access;
pub mod data;
pub mod export;
pub mod index;
pub mod path;
pub mod txn;

#[cfg(feature = "permissions")]
pub mod acl;

#[cfg(feature = "permissions")]
pub mod perm;

/// The per-inode timestamps exposed by the `entry-timestamps` feature.
#[cfg(feature = "entry-timestamps")]
pub mod inode;

pub mod entry {
    //! Directory-listing types: the [`Entry`] rows (name, [`EntryKind`] and [`AKey`](crate::AKey)) yielded by `ls`.

    pub use crate::engine::{Entry, EntryKind};
}

pub use self::{
    data::AData,
    db::{ArborDb, ArborDbBuilder},
    durability::Durability,
    error::{AdbError, AdbResult},
    fkey::FKey,
    key::AKey,
    vnode::NodeKind,
    table::Table,
    value::Value,
};

/// Derives [`AData`] for a struct or an enum, generating its `ArborXxx` / `ArborXxxMut`
/// accessors and an `ArborXxxDesc` companion; a struct also gets [`AFlatten`](data::AFlatten),
/// so that another struct may flatten it, unless it is stored as the list of its fields
/// (`#[arbor(positional)]`). Shares the `AData` name with the
/// trait (distinct namespaces), so `use arbordb::AData;` brings both into scope.
#[cfg(feature = "derive")]
pub use arbordb_derive::AData;
