//! The `#[arbor(...)]` attributes that each shape of a type reads.

use syn::Error;

use crate::{
    attr::container::{ContainerAttrs, TypeKey as Key},
    enums::Tagging::{self, Adjacent, External, Internal, Untagged},
    generics::Generics,
};

/// A type stored as another one, as the refusal of an attribute there ends, with why none applies
/// that describes how the type would be stored itself.
pub(crate) const STORED_AS_ANOTHER: &str =
    "a type stored as another one (`from` / `into` / `try_from`): the other type is stored and loaded in its place";

/// What the derive stores a type as, which tells the attributes that it reads on the type.
#[derive(Clone, Copy)]
pub(crate) enum TypeShape {
    /// Another type, stored and loaded in its place (`from` / `into` / `try_from`), whatever the type is itself.
    Delegated,
    /// The object of its fields: a struct.
    Struct,
    /// The list of its fields, each at its position: a struct marked `positional`.
    Positional,
    /// One of its variants, told by its tagging: an enum.
    /// The flag says whether one of them is the `other` one, which loads any tag that no other variant takes.
    Enum(Tagging, bool),
}

/// The refusals of the attributes of `container` that do nothing on the type, each pointing at its key:
/// those that the expansion of a type of the shape `shape`, whose parameters are those of `generics`, never reads.
pub(crate) fn unused_on_type(container: &ContainerAttrs, shape: TypeShape, generics: &Generics) -> Vec<Error> {
    container
        .given()
        .iter()
        .filter_map(|given| {
            let unread = unread(*given.key(), shape, container, generics);

            given.refusal(unread.map(|site| format!("does not apply to {site}")))
        })
        .collect()
}

/// The type, as the refusal of `key` ends, with why the key does nothing there, or none where the expansion reads it.
fn unread(key: Key, shape: TypeShape, container: &ContainerAttrs, generics: &Generics) -> Option<&'static str> {
    use TypeShape::{Delegated, Enum, Positional, Struct};

    match (key, shape) {
        // Each has the type stored as another one, whatever it is.
        (Key::From | Key::Into | Key::TryFrom, _) => None,
        // The names of the fields, or the tags of the variants.
        (Key::RenameAll, Struct | Enum(External | Internal | Adjacent, _)) => None,
        // They select the tagging: an enum that has one is of a shape that reads it,
        // but for a `content` without a `tag`, and for either beside `untagged`.
        (Key::Tag, Enum(External | Internal | Adjacent, _)) => None,
        (Key::Content, Enum(Internal | Adjacent, _)) => None,
        (Key::Untagged, Enum(..)) => None,
        // The error of a value that matches no variant, which an `other` variant loads instead.
        (Key::Expecting, Enum(Untagged, _) | Enum(External | Internal | Adjacent, false)) => None,
        (Key::Bound, _) if binds(container, generics) => None,
        (Key::Index, Struct | Positional) => None,
        // It selects the shape of the struct that has it.
        (Key::Positional, Struct | Positional) => None,

        // no-coverage:start — attribute-validation error (invalid input never compiles)
        (
            Key::RenameAll | Key::Tag | Key::Content | Key::Untagged | Key::Expecting | Key::Index | Key::Positional,
            Delegated,
        ) => Some(STORED_AS_ANOTHER),
        (Key::Tag | Key::Content | Key::Untagged, Struct | Positional) => Some("a struct, which has no variant to tag"),
        (Key::Expecting, Struct | Positional) => Some("a struct, which has no variant for a value to match"),
        (Key::RenameAll, Positional) => Some("a positional struct, which stores each field at its position"),
        (Key::Positional, Enum(..)) => {
            Some("an enum, which stores the elements of a tuple variant at their positions without it")
        }
        (Key::RenameAll, Enum(Untagged, _)) => Some("an untagged enum, which stores no tag to rename"),
        (Key::Tag, Enum(Untagged, _)) => Some("an untagged enum, which stores no tag"),
        (Key::Content, Enum(Untagged, _)) => Some("an untagged enum, which stores the payload of a variant bare"),
        (Key::Content, Enum(External, _)) => {
            Some("an enum with no `tag`, which stores the payload of a variant at the name of its tag")
        }
        (Key::Expecting, Enum(External | Internal | Adjacent, true)) => {
            Some("an enum with an `other` variant, which loads any tag that no other variant takes")
        }
        (Key::Bound, _) if !generics.is_generic() => {
            Some("a type with no generic parameter, which leaves it nothing to bound")
        }
        (Key::Bound, _) => {
            Some("a type with no type parameter, where it is empty: the derive adds no bound there for it to replace")
        }
        (Key::Index, Enum(..)) => Some("an enum, which has no field of its own for a column to name"),
        // no-coverage:stop
    }
}

/// Whether the `bound` of `container` changes the bounds of the impls of a type with the parameters of `generics`:
/// it replaces those that the derive adds, one on each type parameter, and adds its own, on any parameter.
fn binds(container: &ContainerAttrs, generics: &Generics) -> bool {
    generics.has_type_param() || (generics.is_generic() && container.bound().is_some_and(|bound| !bound.is_empty()))
}
