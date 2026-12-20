//! The `permissions` feature: user/password authentication and per-value ACLs
//! over a *protected* database.
//!
//! A protected database records `permissions` in its `required_features`, so a
//! binary built without this feature refuses to open it (see
//! [`AdbError::DatabaseProtected`](crate::AdbError::DatabaseProtected)). Users,
//! groups, and the key-wrapping keyring live as blobs in the reserved `$metadata`
//! table; per-value ACLs live in the `$inodes` table alongside the timestamps.
//!
//! A database is protected only via [`ArborDb::change_password`](crate::ArborDb::change_password)
//! on a non-protected handle, which promotes it and authenticates the caller as
//! the master user. Creation itself never produces a protected database.
//!
//! A handle acts as the user it authenticated as, or as the guest, and follows each change that the database makes
//! to its users, its groups and its protection, from its next transaction on: a handle kept across the promotion
//! acts as the guest, and one whose user was removed is refused every call that acts as that user
//! (see [`ArborDb::is_readonly`](crate::ArborDb::is_readonly)). A transaction keeps the principal it began with.

mod cell;
mod principal;
mod pubkey;
mod strip;

pub(crate) mod access;
pub(crate) mod integrity;
pub(crate) mod seal;
pub(crate) mod store;

pub mod constants;

pub(crate) use cell::PrincipalCell;
pub(crate) use principal::{Principal, Session};

pub use pubkey::PublicKey;
