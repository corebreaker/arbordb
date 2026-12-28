//! The maps of the standard library as `AData`: an object vnode with one `T` vnode per entry, at the name of its key.
//!
//! The name of a key is data, any text ([`AMapKey`]):
//! `store`, `load` and each method of the accessors reach an entry at that name whole ([`VPath::child_key`]),
//! `.` and `..` included, which [`VPath::child_name`] takes for steps,
//! to the map itself and to the vnode that holds it.
//! So any map round-trips, whether a `Writer` stores it or the direct encoder, which writes each name as it is.
//!
//! [`VPath::child_key`]: crate::path::VPath::child_key
//! [`VPath::child_name`]: crate::path::VPath::child_name

mod accessors;
mod entries;
mod key;

pub use self::{
    accessors::{Map, MapMut},
    key::AMapKey,
};
