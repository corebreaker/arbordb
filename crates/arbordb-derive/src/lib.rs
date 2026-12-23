//! Procedural macros for ArborDb — the `#[derive(AData)]` macro.
//!
//! Do not depend on this crate directly; it is re-exported by `arbordb` behind
//! the `derive` feature. Generated code is fully `::arbordb::`-qualified.

mod accessors;
mod attr;
mod convert;
mod data;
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

use proc_macro::TokenStream;
use syn::{parse_macro_input, DeriveInput};

/// Derives [`AData`](../arbordb/data/trait.AData.html) for a struct or enum,
/// generating its `ArborXxx` / `ArborXxxMut` accessors and an `ArborXxxDesc`
/// companion. A struct also gets [`AFlatten`](../arbordb/data/trait.AFlatten.html),
/// which `#[arbor(flatten)]` requires of the type of each field it flattens.
///
/// The definition may name the type itself as `Self`, in the type of a field or in a bound:
/// its accessors read it as the type, rather than as themselves.
/// It may declare any parameter, a lifetime included, which its accessors take after a lifetime of their own, `'__t`:
/// that name, as any other that starts with `__`, is left to the derive.
#[proc_macro_derive(AData, attributes(arbor))]
pub fn derive_adata(input: TokenStream) -> TokenStream {
    let input = parse_macro_input!(input as DeriveInput);

    expand::expand(input)
        .unwrap_or_else(syn::Error::into_compile_error)
        .into()
}
