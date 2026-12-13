//! The [`AFlatten`] marker: the types that an `#[arbor(flatten)]` field may hold.

use super::AData;

/// A type that an `#[arbor(flatten)]` field may hold:
/// one stored as an object, whose fields merge into the object of the struct that holds the field.
///
/// A flattened field is stored and loaded at the vnode of its parent, rather than at a child of its own.
/// So its type's [`store`](AData::store) must write its fields into the object it finds there, beside the parent's,
/// without clearing that object or replacing it with a vnode of another kind,
/// and its [`load`](AData::load) must read back only the fields it owns.
///
/// `#[derive(AData)]` implements it for each struct with named fields, which it stores field by field,
/// and requires it of the type of each `flatten` field, so that a field of any other type fails to compile:
///
/// - a scalar or a list would replace the object, and the parent's other fields with it;
/// - an `Option` stores its `None` as a `Null` leaf, which would replace the object too;
/// - an enum clears its vnode before it stores a variant, so that a single variant survives a change;
/// - a map clears the object that holds the parent's fields, and loads every field of the object as one of its entries.
///
/// The derive leaves out a type that `from` / `into` / `try_from` store as another one,
/// whatever that other type: such a type may implement it by hand, as may a hand-written [`AData`] type,
/// if it keeps the contract above.
/// Only a breach that would replace the object, or clear it, is caught, and only by `store`:
/// the in-memory writer that builds the value refuses a write that would replace a container an earlier write placed.
///
/// The fields of a flattened struct share the object of its parent, which holds one vnode per name.
/// The derive of the parent cannot see their names,
/// so a field of the parent that one of them shadows is caught by `store` alone:
/// the in-memory writer refuses a second scalar at one leaf with
/// [`NodeWrittenTwice`](crate::AdbError::NodeWrittenTwice), and a container where a leaf stands.
#[diagnostic::on_unimplemented(
    message = "`{Self}` cannot be flattened: it is not stored as an object that merges into its parent's",
    label = "flattened here",
    note = "`#[arbor(flatten)]` takes a struct with named fields, which `#[derive(AData)]` stores field by field"
)]
pub trait AFlatten: AData {}
