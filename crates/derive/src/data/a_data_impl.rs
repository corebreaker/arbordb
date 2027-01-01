//! The `AData` impl of a struct, around the code that depends on the container of its fields ([`Layout`]).

use proc_macro2::TokenStream;
use quote::quote;
use syn::Ident;

use super::layout::Layout;
use crate::{
    companions::Companions,
    fields::Field,
    field_code::any,
    flatten::{flattened_types, names_checked},
    generics::Generics,
    loading,
    missing::{self, may_all_be_missing, may_not_end},
};

/// Generates `impl AData for Struct`, storing/loading one child vnode per field.
/// The struct is stored as an object, whatever its fields, or as a list if it is `positional`,
/// and tells which it stores (`stored`): so the derive of an index refuses a column on a field that holds one,
/// which it would never read as a scalar, but lets it go through that field, to one of those of the struct
/// (`index::indexed_impl`).
/// Its flattened fields alone are loaded from its own vnode, by types that may lead back to it (`loading`).
/// Where each of its fields may be missing, its `load` looks at that vnode first, which must be of its kind,
/// and it fails below the depth that a value reaches, rather than go down without end where nothing stands (`missing`).
/// `packed` says whether the struct is (`packed::is_packed`), which has each of its fields read through a copy.
/// `checks` are the assertions that no two fields sharing the struct's object are stored at one name
/// (`flatten::shadowing_checks`), which the `store` and `load` of a generic struct evaluate:
/// its `store`, where it tells its fields, unless it is packed ([`tell_parts`](super::tell_parts)).
pub(crate) fn a_data_impl(
    name: &Ident,
    companions: &Companions,
    fields: &[Field],
    positional: bool,
    packed: bool,
    generics: &Generics,
    checks: &[TokenStream],
) -> TokenStream {
    let Layout {
        told,
        store,
        looked_at,
        loads,
        encode_node,
    } = Layout::of(fields, positional, packed);

    let (ref_name, mut_name) = (companions.ref_name(), companions.mut_name());
    let impl_generics = generics.adata_impl();
    let ty_generics = generics.adata_ty();
    let where_clause = generics.adata_where_flattening(flattened_types(fields));
    let accessor_ty = generics.accessor_ty();
    let checked = names_checked(checks, generics);
    let store_checked = packed.then_some(&checked);

    // Without a flattened field, the `load` goes down into the value: it has nothing to note.
    let comes_back = any(flattened_types(fields), &quote! { COMES_BACK });
    let noted = comes_back
        .is_some()
        .then(|| loading::noted_or_failed(&loading::own_constant()));
    let comes_back = comes_back.unwrap_or_else(|| quote! { false });

    let parts = || fields.iter().map(Field::part);
    let may_not_end = may_not_end(parts());
    let missing = missing::constants(|constant| may_all_be_missing(parts(), constant), may_not_end.as_ref());
    let within_reach = may_not_end.is_some().then(|| {
        quote! {
            if <Self as ::arbordb::data::AData>::MAY_NOT_END {
                ::arbordb::data::within_reach::<Self, __R>(__reader, __at)?;
            }
        }
    });

    quote! {
        #[automatically_derived]
        impl #impl_generics ::arbordb::data::AData for #name #ty_generics #where_clause {
            type Ref<'__t> = #ref_name #accessor_ty;
            type Mut<'__t> = #mut_name #accessor_ty;

            #told
            const COMES_BACK: ::core::primitive::bool = #comes_back;
            #missing

            fn store<__W: ::arbordb::access::Writer>(
                &self,
                __writer: &__W,
                __at: &::arbordb::path::VPath,
            ) -> ::arbordb::AdbResult<()> {
                #store_checked
                #store

                ::core::result::Result::Ok(())
            }

            fn load<__R: ::arbordb::access::Reader>(
                __reader: &__R,
                __at: &::arbordb::path::VPath,
            ) -> ::arbordb::AdbResult<Self> {
                #checked
                #noted
                #within_reach
                #looked_at

                ::core::result::Result::Ok(Self {
                    #loads
                })
            }

            #encode_node
        }
    }
}
