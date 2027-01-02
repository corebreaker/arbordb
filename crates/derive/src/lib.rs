//! Procedural macros for ArborDb — the `#[derive(AData)]` macro.
//!
//! Do not depend on this crate directly; it is re-exported by `arbordb` behind
//! the `derive` feature. Generated code is fully `::arbordb::`-qualified.
//!
//! That code names hidden items of `arbordb`, which change from one release to the next:
//! each release of `arbordb` requires this crate at its own version, and at no other.

mod accessors;
mod allowed_lints;
mod attr;
#[cfg(test)]
mod bare_names;
mod companions;
mod convert;
mod data;
mod derived_name;
mod desc;
mod encoding;
mod enums;
mod expand;
mod field_code;
mod field_type;
mod fields;
mod flatten;
mod generics;
mod index;
mod loading;
mod missing;
mod packed;
mod parameters;
mod path_name;
mod place;
mod positions;
mod refusal;
mod self_type;
mod stored;
mod tokens;
mod vpath;

use proc_macro::TokenStream;

/// Derives [`AData`](../arbordb/data/trait.AData.html) for a struct or enum,
/// generating its `ArborXxx` / `ArborXxxMut` accessors and an `ArborXxxDesc`
/// companion. A struct also gets [`AFlatten`](../arbordb/data/trait.AFlatten.html),
/// which `#[arbor(flatten)]` requires of the type of each field it flattens.
///
/// A struct is stored as an object, which holds the name of each field.
/// One marked `#[arbor(positional)]` is stored as the list of its fields instead, in declaration order,
/// which spares their names: a value that is one small struct takes far less room so.
/// In a list of many of them, the names weigh next to nothing already, since a value holds each of them once.
/// Its accessors, its descriptor and its indexes name its fields all the same.
/// The order of the fields then tells them apart in every value stored:
///
/// - one is added after the others alone, with a `default` or as an `Option`, for the values stored before to load;
/// - one moved, inserted among the others or taken out changes what these values mean, and so does a `skip` or a
///   `skip_store` given to a field, or taken from it: the fields after it change places;
/// - a list with more elements than the struct has fields fails to load, as does an object, stored before the struct
///   was positional.
///
/// Such a struct takes no attribute that names a field (`rename_all`, `rename`, `alias`), nor one that merges it
/// into an object: it has no `flatten` field, and gets no `AFlatten`.
/// `skip_store_if` applies to its last field alone, whose omission moves no other.
///
/// An enum may have no variant: it then has no value to store, and no value loads as one.
/// A struct may be `#[repr(packed)]`: each field that it stores is then copied first, and must be `Copy`,
/// as the derives of the standard library have it.
///
/// The type may hold values of itself, through a list, a map or a pointer (`Option<Box<Node>>`),
/// in a field of its own or in a struct that it flattens.
/// An untagged enum may hold one bare, in a newtype variant around a `Box`:
/// the variant is stored as the value that it holds is, and so loads as it, where a struct variant tells the two apart.
/// A `load` that comes back to the type, at the vnode that it was given, fails rather than never end:
/// such an enum then tries its next variant. A struct that flattens itself has no value:
/// through a `Box`, an `Rc` or an `Arc`, it fails to compile, and through a box written by hand, it loads none.
/// Nor does a `load` go down without end where nothing stands: for a field that is missing,
/// an untagged enum tries no variant around a `Box`, an `Rc` or an `Arc`, around a type written by hand,
/// around one stored as another one, or around a struct that holds any of them, since each may hold the enum in turn.
/// The definition may name the type itself as `Self`, in the type of a field or in a bound:
/// its accessors read it as the type, rather than as themselves.
/// It may declare any parameter, a lifetime included, which its accessors take after a lifetime of their own, `'__t`,
/// but a type parameter with the name of the type, or with that of one of its accessors, which it would hide.
///
/// A struct whose fields may all be missing, each an `Option` or with a `default`, say, may be missing itself:
/// each of its fields then loads by default. It needs its object as any other struct does,
/// and fails to load from a scalar, from a `None` or from a list.
/// It takes any object, since a struct ignores the fields that it does not know:
/// in an untagged enum, whose first variant that loads wins, it goes after the other structs, and after a map.
/// A `Value` takes anything, and goes after them all.
/// A positional one needs its list, and takes one that lacks its last fields, where they may be missing:
/// it goes there after the types that hold fewer elements, and before a `Vec`, which takes any number of them.
///
/// The names in the definition are free, and so are those of the items around it:
/// the code of the derive names what it uses by its whole path.
/// It takes for itself those that start with `__` alone, and those of the three types that it declares beside the type.
///
/// What a definition gets wrong is reported where it says it. The derive refuses what it can tell from the definition;
/// the compiler tells the rest, which depends on what a name stands for, at the type of the field that is not `AData`,
/// or at the path that an attribute gives to a function of another signature.
///
/// An `#[arbor(...)]` attribute that does nothing where it is written fails to compile:
/// one that the derive never reads there, as the `tag` of a struct,
/// or one that only repeats what another one there already does, as `skip_load` beside `skip`.
///
/// The compiler reports nothing about the code that the derive writes, nor does clippy:
/// a type marked `#[deprecated]` is so for its users alone, and what a public type gets beside it is documented.
/// A lint that the definition allows is allowed on that code too, whether on the type, on a parameter, on a variant
/// or on a field.
#[proc_macro_derive(AData, attributes(arbor))]
pub fn derive_adata(input: TokenStream) -> TokenStream {
    syn::parse(input)
        .and_then(expand::expand)
        .unwrap_or_else(refusal::reported)
        .into()
}
