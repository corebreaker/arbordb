//! Per-table caches that amortize path resolution and hot a-node reads.
//!
//! Each table keeps one [`PathCache`]: a path-resolution LRU (an [`APath`](crate::path::APath) to its
//! [`AKey`](crate::AKey)), an entry-blob LRU (an `AKey` to a private copy of its entry bytes),
//! a kind LRU (an `AKey` to its [`EntryKind`](crate::entry::EntryKind)) and, on a protected database,
//! the inode-bytes and MAC-verified LRUs. Only a [`ReadTxn`](crate::txn::ReadTxn) uses them;
//! a writer sees its own uncommitted state and must never cache.
//!
//! **One generation at a time.** A cached entry holds only for the database
//! generation it was read under, and every commit moves that generation on. So each
//! LRU holds a single generation (see [`Generational`](generational::Generational)):
//! the commit retires everything held, a lookup under another generation misses, and
//! a snapshot older than the cache neither reads nor fills it — it reads straight
//! from its own pages instead.
//!
//! **Bounded blobs only.** A read never needs a copy to navigate an entry: on a miss
//! it borrows the engine's page in place (see [`EntryBlob`](crate::engine::EntryBlob)).
//! The blob cache only spares a warm read the engine lookup, so it keeps copies of
//! entries up to a size limit alone, within a memory budget — both set through
//! [`ArborDbBuilder`](crate::ArborDbBuilder), see [`BlobCacheLimits`]; a larger entry
//! is read in place every time, never copied.
//!
//! **Kinds alone.** A read that needs nothing but an a-node's kind — `kind`, `exists`, each child of an `ls` —
//! takes it from the kind cache, or failing that from the tag at the head of the entry:
//! the blob cache's copy if it holds one, or else the engine's page, read in place.
//! It caches that kind alone, never the entry: listing a directory copies none of its children,
//! however large they are, and leaves the blob cache to the entries that reads navigate.

mod generational;
mod limits;
mod path_cache;

pub(crate) use self::{limits::BlobCacheLimits, path_cache::PathCache};
