//! Paths: addresses into the stored data.
//!
//! Two path types split along the storage boundary:
//!
//! - An [`APath`] addresses a whole stored [`Value`](crate::Value) — a filesystem-like slash-separated address of
//!   **names only** (`users/alice`), with no list index. It is resolved down the directories, name by name.
//! - A [`VPath`] navigates **inside** a value, to a vnode or a scalar leaf. Object fields are named (`a/b`); list
//!   elements are indexed (`a/t[5]`), the index binding to the preceding name without a separator.
//!
//! The text of an `APath` may start with a `/`, which changes nothing: `/users/alice` is `users/alice`.
//! That of a `VPath` may not, which tells the two apart.
//!
//! Both normalize `.` (current, dropped) and `..` (parent, removes the preceding
//! segment) at parse time and never store them; a `..` above the root is an error.
//! A `VPath` holds either as a name in one case alone: the path of the entry of a map at such a key (see [`VPath`]).
//! The `/` operator appends to a `VPath`: another path joins segment-wise
//! (`a / b`), a string adds one field name (`a / "x"`). See [`VPath::join`] /
//! [`PathTail`].
//!
//! Path-addressed methods accept either kind by trait, never a bare string only:
//! filesystem methods take [`IntoArborPath`] (an [`APath`] or a string), value-side
//! methods take [`IntoValuePath`] (a [`VPath`] or a string). So a pre-built path —
//! including one assembled with `/` — and a string literal are interchangeable.
//!
//! Where a method reads, it takes [`IntoLocation`]: an access path as above, an [`AKey`](crate::AKey),
//! the identity of what stands there, which leads to it wherever it is moved,
//! or an [`FKey`](crate::FKey), a link, which leads to it from any table. A [`Location`] holds any of them.

mod a_path;
mod at;
mod follow;
mod functions;
mod into_arbor_path;
mod into_location;
mod into_value_path;
mod location;
mod place;
mod segment;
mod step;
mod steps;
mod tail;
mod tree_id;
mod v_path;

pub use self::{
    a_path::APath,
    into_arbor_path::IntoArborPath,
    into_location::IntoLocation,
    into_value_path::IntoValuePath,
    location::Location,
    segment::Segment,
    tail::PathTail,
    v_path::VPath,
};

pub(crate) use self::{
    at::At,
    follow::{Arrival, Vnodes},
    functions::{is_step, strip_root_slash},
    segment::position,
    tree_id::{TreeId, TreeIds, TreeState},
};
