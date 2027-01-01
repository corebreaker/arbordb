//! The [`AFlatten`] marker: the types that an `#[arbor(flatten)]` field may hold.

use super::{AData, FieldNames, Tell};

/// A type that an `#[arbor(flatten)]` field may hold:
/// one stored as an object, whose fields merge into the object of the struct, or of the struct variant,
/// that holds the field.
///
/// A flattened field is stored and loaded at the vnode of its parent, rather than at a child of its own.
/// So its type's [`store`](AData::store) must write its fields into the object it finds there, beside the parent's,
/// without clearing that object or replacing it with a vnode of another kind,
/// and its [`load`](AData::load) must read back only the fields it owns.
///
/// `#[derive(AData)]` implements it for each struct with named fields that it stores as an object,
/// and requires it of the type of each `flatten` field, of a struct or of a struct variant.
/// A range is `AFlatten` as well (`Range<T>`, `RangeInclusive<T>`, `RangeFrom<T>`, `RangeTo<T>`):
/// its bounds stand at the names `start` and `end`, among the fields of the struct that holds it.
/// A pointer of the standard library is `AFlatten` where what it holds is (`Box<T>`, `Rc<T>`, `Arc<T>`, `Cow<'_, T>`),
/// and so is a wrapper that is stored as what it holds (`Reverse<T>`, `Wrapping<T>`, `Saturating<T>`).
/// A field of any other type fails to compile:
///
/// - a scalar or a list would replace the object, and the parent's other fields with it, whether the list is that of a
///   `Vec`, of a tuple, or of a struct marked `#[arbor(positional)]`;
/// - an `Option` stores its `None` as a `Null` leaf, which would replace the object too;
/// - an enum clears its vnode before it stores a variant, so that a single variant survives a change;
/// - a map clears the object that holds the parent's fields, and loads every field of the object as one of its entries;
/// - a [`Value`](crate::Value) does what a scalar, a list or a map does, whichever it holds.
///
/// The derive leaves out a type that `from` / `into` / `try_from` store as another one,
/// whatever that other type: such a type may implement it by hand, as may a hand-written [`AData`] type,
/// if it keeps the contract above.
/// Only a breach that would replace the object, or clear it, is caught, and only by `store`:
/// the in-memory writer that builds the value refuses a write that would replace a container an earlier write placed.
///
/// The type of a `flatten` field may hold values of the type that flattens it, through a list, a map or an option:
/// a `Doc` may flatten a `History<Doc>`, which keeps the earlier states of the document in a `Vec<Doc>`.
/// One that holds such a value bare leads back to the type at the very vnode that it is loading,
/// and the type has no value then. Through a `Box<Doc>`, an `Rc` or an `Arc`, it fails to compile.
/// Through a box written by hand around a `Doc`, its `load` fails there, rather than never end.
///
/// A generic type may flatten its own parameter, which must then be `AFlatten` wherever the type is stored or loaded.
/// Any other type that depends on a parameter must be `AFlatten` by the bounds of the generic type alone,
/// those of its definition or of `#[arbor(bound = "...")]`, or the definition fails to compile:
///
/// - A `History<T>` is so by the bound that the derive adds, `T: AData`.
/// - A struct that flattens a `T` in turn needs `T: AFlatten`.
/// - An associated type needs `type Meta: AFlatten` in its trait, or a bound `K::Meta: AFlatten`.
///
/// That last bound overflows the compiler where the associated type holds values of the type that flattens it:
/// only its trait can say then that it is `AFlatten`.
///
/// The fields of a flattened struct share the object of its parent, which holds one vnode per name:
/// two fields stored at one name would share a vnode, and `store` keep one of them, or merge them.
/// So the derive implements this trait with the names at which the struct stores its fields,
/// and the aliases from which they load where they are missing, those of the structs it flattens in turn included,
/// and the derive of a struct, or of an enum whose struct variant flattens it, refuses to compile
/// a field stored at one of those names, or two flattened fields that hold one, whatever their kinds:
/// a scalar, a list, a map, a struct, an option or an enum.
/// It refuses as well an alias at the name of another field of the object, whether a flattened struct holds the one,
/// the other or both: where the field with the alias is missing, it would load the other's value.
/// It refuses as well, in a variant of an internally tagged enum, whose tag shares the object of the variant's fields,
/// a flattened struct that holds the name of the tag, or a field with that alias.
/// A generic type is checked once its type parameters are known, where it is stored or loaded:
/// `cargo build` reports a clash there, but `cargo check` does not.
/// A hand-written impl declares no name, nor alias: no alias is checked against its fields,
/// and a field it shadows is caught by `store` alone, if at all:
/// the in-memory writer refuses a second scalar at one leaf with
/// [`NodeWrittenTwice`](crate::AdbError::NodeWrittenTwice), and a vnode where one of another kind stands,
/// but keeps a container of the wanted kind, into which the second field then writes.
#[diagnostic::on_unimplemented(
    message = "`{Self}` cannot be flattened: it is not stored as an object that merges into its parent's",
    label = "flattened here",
    note = "`#[arbor(flatten)]` takes a range, or a struct with named fields, which `#[derive(AData)]` stores \
            as an object, unless it is `positional`"
)]
pub trait AFlatten: AData {
    /// The names at which the type stores its fields, in the object of the struct or variant that flattens it,
    /// and the aliases from which they load, which the derive of that struct or enum checks its own against,
    /// in constants: none, unless the impl declares them.
    /// `#[derive(AData)]` declares those of the struct's fields, and of the structs it flattens in turn.
    /// Public only so that the code the derive generates can declare and check them from the user's crate;
    /// it is **not** part of the stable API.
    #[doc(hidden)]
    const NAMES: &'static FieldNames = &FieldNames::NONE;

    /// Tells the fields of the value to `parts`, those of the object that it merges into.
    ///
    /// The derive writes it, for the fields of its struct to be written straight away among those of its parent
    /// ([`Tell`]), as ArborDb does for its own types.
    /// By default, [`store`](AData::store) writes them: nothing else tells those of a type written by hand.
    /// Public only so that the code the derive generates can define it in the user's crate;
    /// it is **not** part of the stable API.
    #[doc(hidden)]
    fn tell_parts<'t, P: Tell<'t>>(&'t self, parts: &mut P) {
        parts.merge(|writer, at| self.store(writer, at));
    }
}
