//! Codegen for the struct's `AData` impl (store / load).

use crate::{
    fields::Field,
    field_code::{load_field, store_field},
    flatten::{flattened_types, names_checked},
    generics::Generics,
};
use proc_macro2::TokenStream;
use quote::quote;
use syn::Ident;

/// Generates `impl AData for Struct`, storing/loading one child vnode per field.
/// The struct is stored as an object, whatever its fields: never as a scalar (`SCALAR`),
/// so that the derive of an index refuses a column on a field that holds one (`index::indexed_impl`).
/// `checks` are the assertions that no two fields sharing the struct's object are stored at one name
/// (`flatten::shadowing_checks`), which the `store` and `load` of a generic struct evaluate.
pub(crate) fn a_data_impl(
    name: &Ident,
    ref_name: &Ident,
    mut_name: &Ident,
    fields: &[Field],
    generics: &Generics,
    checks: &[TokenStream],
) -> TokenStream {
    // Each field is stored into, and loaded from, the struct's own object, at `at`.
    let object = quote! { at };

    // Only in-shape fields are written; `skip_store_if` makes the write conditional,
    // and `store_with` / `with` replace the field type's `AData::store`.
    let stores = fields.iter().map(|field| {
        let ident = field.used_ident();

        store_field(field, &quote! { &self.#ident }, &object)
    });

    let loads = fields.iter().map(|field| {
        let ident = field.used_ident();
        let load = load_field(field, &object);

        quote! {
            #ident: #load,
        }
    });

    // A direct `encode_node` override (the typed direct encoder, bypassing the `Value`
    // tree) is possible when every stored field emits straight through
    // `AData::encode_node`: none is flattened (which merges another value's fields into
    // this object, needing a runtime merge) nor uses a custom `store_with` (which is a
    // `Writer`-based store, not a blob emission). Those cases keep the trait's
    // `Value`-based default, which is always correct — just not the fast path.
    let encode_node = {
        let storable: Vec<&Field> = fields.iter().filter(|field| field.attrs().in_shape()).collect();
        let simple = storable
            .iter()
            .all(|field| !field.attrs().is_flatten() && field.attrs().store_fn().is_none());

        if simple {
            // Emit the fields in stored-name order (the order a `BTreeMap` — and so the
            // `Value` default — would), children first, then the object vnode. A
            // `skip_store_if` field is pushed conditionally; the remaining entries stay
            // sorted, which `object` requires.
            let mut sorted = storable;
            sorted.sort_by(|a, b| a.name().cmp(b.name()));

            let count = sorted.len();
            let pushes = sorted.iter().map(|field| {
                let ident = field.used_ident();
                let stored = field.name();

                let emit = quote! {
                    let __off = ::arbordb::data::AData::encode_node(&self.#ident, __enc)?;
                    __entries.push((#stored, __off));
                };

                match field.attrs().skip_store_if() {
                    Some(predicate) => quote! {
                        if !#predicate(&self.#ident) {
                            #emit
                        }
                    },
                    None => emit,
                }
            });

            quote! {
                fn encode_node(
                    &self,
                    __enc: &mut ::arbordb::data::NodeEncoder,
                ) -> ::arbordb::AdbResult<u32> {
                    let mut __entries: ::std::vec::Vec<(&str, u32)> =
                        ::std::vec::Vec::with_capacity(#count);
                    #(#pushes)*

                    ::core::result::Result::Ok(__enc.object(&__entries))
                }
            }
        } else {
            quote! {}
        }
    };

    let impl_generics = generics.adata_impl();
    let ty_generics = generics.adata_ty();
    let where_clause = generics.adata_where_flattening(flattened_types(fields));
    let accessor_ty = generics.accessor_ty();
    let checked = names_checked(checks, generics);

    quote! {
        #[automatically_derived]
        impl #impl_generics ::arbordb::data::AData for #name #ty_generics #where_clause {
            type Ref<'__t> = #ref_name #accessor_ty;
            type Mut<'__t> = #mut_name #accessor_ty;

            const SCALAR: bool = false;

            fn store<__W: ::arbordb::access::Writer>(
                &self,
                writer: &__W,
                at: &::arbordb::path::VPath,
            ) -> ::arbordb::AdbResult<()> {
                #checked
                ::arbordb::access::Writer::ensure_container(writer, at, false)?;
                #(#stores)*

                ::core::result::Result::Ok(())
            }

            fn load<__R: ::arbordb::access::Reader>(
                reader: &__R,
                at: &::arbordb::path::VPath,
            ) -> ::arbordb::AdbResult<Self> {
                #checked
                ::core::result::Result::Ok(Self {
                    #(#loads)*
                })
            }

            #encode_node
        }
    }
}
