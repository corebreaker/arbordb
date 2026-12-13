//! Parsing of the `#[arbor(...)]` attribute namespace.
//!
//! One struct per attribute site — [`ContainerAttrs`] on the type, [`FieldAttrs`]
//! on a field of a struct or of an enum variant, [`VariantAttrs`] on an enum variant — plus the shared
//! [`RenameRule`] casing set, and [`Keys`](keys::Keys), with which each of them, and an `index(...)`,
//! refuses a key given twice to its site. The codegen modules consume the parsed attributes;
//! they never re-parse the `syn` AST for naming.

mod container;
mod default;
mod field;
pub(crate) mod keys;
mod rename;
mod strings;
mod variant;

pub(crate) use self::{container::ContainerAttrs, field::FieldAttrs, rename::RenameRule, variant::VariantAttrs};
