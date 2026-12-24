//! Procedural macros for ArborDb — the `#[derive(AData)]` macro.
//!
//! Do not depend on this crate directly; it is re-exported by `arbordb` behind
//! the `derive` feature. Generated code is fully `::arbordb::`-qualified.

mod accessors;
mod allowed_lints;
mod attr;
mod convert;
mod data;
mod derived_name;
mod desc;
mod enums;
mod expand;
mod field_code;
mod fields;
mod flatten;
mod generics;
mod index;
mod path_name;
mod refusal;
mod self_type;
mod tokens;

use proc_macro::TokenStream;
use syn::{parse_macro_input, DeriveInput};

/// Derives [`AData`](../arbordb/data/trait.AData.html) for a struct or enum,
/// generating its `ArborXxx` / `ArborXxxMut` accessors and an `ArborXxxDesc`
/// companion. A struct also gets [`AFlatten`](../arbordb/data/trait.AFlatten.html),
/// which `#[arbor(flatten)]` requires of the type of each field it flattens.
///
/// The type may hold values of itself, through a list, a map or an option,
/// in a field of its own or in a struct that it flattens.
/// The definition may name the type itself as `Self`, in the type of a field or in a bound:
/// its accessors read it as the type, rather than as themselves.
/// It may declare any parameter, a lifetime included, which its accessors take after a lifetime of their own, `'__t`:
/// that name, as any other that starts with `__`, is left to the derive.
///
/// An `#[arbor(...)]` attribute that does nothing where it is written fails to compile:
/// one that the derive never reads there, as the `tag` of a struct,
/// or one that only repeats what another one there already does, as `skip_load` beside `skip`.
///
/// The compiler reports nothing about the code that the derive writes, nor does clippy:
/// a type marked `#[deprecated]` is so for its users alone, and what a public type gets beside it is documented.
/// A lint that the definition allows, on the type, on a variant or on a field, is allowed on that code too.
#[proc_macro_derive(AData, attributes(arbor))]
pub fn derive_adata(input: TokenStream) -> TokenStream {
    let input = parse_macro_input!(input as DeriveInput);

    expand::expand(input)
        .unwrap_or_else(syn::Error::into_compile_error)
        .into()
}
