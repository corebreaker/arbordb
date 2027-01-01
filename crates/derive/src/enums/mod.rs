//! Codegen for `#[derive(AData)]` on enums (serde-style tagging representations).
//!
//! The default is EXTERNAL tagging: the value vnode is an object with ONE field
//! named after the active variant's tag, holding the payload. `#[arbor(tag = ...)]`
//! selects INTERNAL tagging, `tag` + `content` ADJACENT, and `untagged` UNTAGGED
//! (see [`repr::EnumRepr`]). `store` clears the vnode first, so exactly one variant
//! survives a change: it removes the vnode, or replaces an element of a list by a `Null` leaf,
//! so that the elements after it keep their index.
//!
//! The stored tag is the variant's `rename`, else the container's `rename_all`
//! applied to the variant name, else the name verbatim. `alias` tags are accepted
//! on load only. `#[arbor(other)]` marks a unit variant as the catch-all for an
//! unknown tag; without one, the `load` fails with `VariantNotFound`,
//! which tells what the enum takes if `#[arbor(expecting = "...")]` says it.
//! Two variants may not take one tag, as the tag that one stores or as an alias ([`tags`]):
//! the tag that a value holds loads one variant alone. Nor may a variant take one twice, which changes nothing.
//! An untagged enum stores no tag, so none of these applies to it but `expecting` (`attr::table`):
//! it tries its variants in declaration order, as Serde does, and one that an earlier one hides never loads.
//! Nor does one that holds the enum bare, and so leads back to it at its own vnode:
//! the enum gives it up there, and tries the next one ([`loading`](crate::loading)).
//! Where nothing stands, it tries none that may lead back to it, a step further down each time
//! ([`missing`](crate::missing)).
//! Where none loads, it fails with `VariantNotFound` too, unless one of them could not read the value,
//! whose error it then passes on (`::arbordb::data::Attempts`).
//!
//! The fields of a struct variant take the attributes of the fields of a struct, with the same effect,
//! but keep their identifiers without a `rename`: `rename_all` renames the tags alone, as Serde's does.
//! The elements of a tuple variant are stored at their positions, and take the attributes
//! that need no name ([`element`]).

mod element;
mod encode;
mod expand;
mod load;
mod repr;
mod shape;
mod store;
mod tagging;
mod tags;
mod variant;

pub(crate) use self::{expand::expand_enum, tagging::Tagging};
