//! The `load` of a type that loads another one from the vnode that it is given itself, rather than from a child of it:
//! the other one may lead back to the type, whose `load` would then ask for itself without end.
//!
//! The derive names such a type in three places: the element that a newtype variant of an untagged enum stores bare,
//! a flattened field, and the type that another one is stored as (`from`, `try_from`).
//! It never sees whether that type leads back to the one that it expands, as a box written by hand does,
//! but its `AData::COMES_BACK` tells whether it may: that of the expanded type takes it.
//! Where it holds, the `load` notes itself for as long as it runs (`arbordb::data::Loading`),
//! and fails where it is asked for meanwhile.
//!
//! A type that loads all that it holds from children of its vnode goes down into the value:
//! its constant is `false`, and its `load` has nothing to note.
//! Where the value holds nothing, a type may go down without end all the same, which `missing` sees to.

use proc_macro2::TokenStream;
use quote::quote;

/// The constant of the type that the derive expands, for its `load` to read: whether it may come back.
pub(crate) fn own_constant() -> TokenStream {
    quote! { <Self as ::arbordb::data::AData>::COMES_BACK }
}

/// The expression that notes the `load` that holds it until its value is dropped, an `Option<Loading>`:
/// `None` where the same `load` runs already. `comes_back`, an expression of type `bool`, tells whether it may.
///
/// The type that it declares is what tells the type of the `load` from any other, by its `TypeId`:
/// the type itself has none where it borrows.
pub(crate) fn noted(comes_back: &TokenStream) -> TokenStream {
    quote! {
        {
            struct __Definition;

            ::arbordb::data::Loading::begin::<__Definition, Self, __R>(#comes_back, __reader, __at)
        }
    }
}

/// The statement that notes the `load` that begins with it, until it returns,
/// or has it fail where the same `load` runs already. `comes_back`, an expression of type `bool`, tells whether it may.
pub(crate) fn noted_or_failed(comes_back: &TokenStream) -> TokenStream {
    quote! {
        let __loading = {
            struct __Definition;

            ::arbordb::data::Loading::begin_or_fail::<__Definition, Self, __R>(#comes_back, __reader, __at)?
        };
    }
}
