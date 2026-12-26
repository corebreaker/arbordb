//! Codegen for the struct's `AData` impl (store / load).

use crate::{
    companions::Companions,
    derived_name::derived,
    fields::Field,
    field_code::{any, data, load_field, store_field, store_unless},
    flatten::{flattened_types, names_checked},
    generics::Generics,
    loading,
    missing::{self, container_checked, may_all_be_missing, may_not_end},
    place::on_type,
    stored,
};
use proc_macro2::TokenStream;
use quote::{quote, quote_spanned};
use syn::Ident;

/// Generates `impl AData for Struct`, storing/loading one child vnode per field.
/// The struct is stored as an object, whatever its fields, and tells which it stores (`stored`):
/// so the derive of an index refuses a column on a field that holds one, which it would never read as a scalar,
/// but lets it go through that field, to one of those of the struct (`index::indexed_impl`).
/// Its flattened fields alone are loaded from its own vnode, by types that may lead back to it (`loading`).
/// Where each of its fields may be missing, its `load` looks at that vnode first, which must be an object,
/// and it fails below the depth that a value reaches, rather than go down without end where nothing stands (`missing`).
/// `packed` says whether the struct is (`packed::is_packed`), which has each of its fields read through a copy.
/// `checks` are the assertions that no two fields sharing the struct's object are stored at one name
/// (`flatten::shadowing_checks`), which the `store` and `load` of a generic struct evaluate.
pub(crate) fn a_data_impl(
    name: &Ident,
    companions: &Companions,
    fields: &[Field],
    packed: bool,
    generics: &Generics,
    checks: &[TokenStream],
) -> TokenStream {
    // Each field is stored into, and loaded from, the struct's own object, at `__at`.
    let object = quote! { __at };

    // Only in-shape fields are written; `skip_store_if` makes the write conditional,
    // and `store_with` / `with` replace the field type's `AData::store`.
    let stores = fields
        .iter()
        .map(|field| store_field(field, &borrowed(field, packed), &object));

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
                let (ty, stored) = (field.ty(), field.name());
                let (data, value) = (data(ty), borrowed(field, packed));

                let emit = quote_spanned! { on_type(ty) =>
                    let __off = #data::encode_node(#value, __enc)?;
                    ::std::vec::Vec::push(&mut __entries, (#stored, __off));
                };

                store_unless(field.attrs().skip_store_if(), &value, emit)
            });

            quote! {
                fn encode_node(
                    &self,
                    __enc: &mut ::arbordb::data::NodeEncoder,
                ) -> ::arbordb::AdbResult<::core::primitive::u32> {
                    ::arbordb::data::NodeEncoder::begin(__enc)?;

                    let mut __entries: ::std::vec::Vec<(&::core::primitive::str, ::core::primitive::u32)> =
                        ::std::vec::Vec::with_capacity(#count);
                    #(#pushes)*

                    ::core::result::Result::Ok(::arbordb::data::NodeEncoder::object(__enc, &__entries))
                }
            }
        } else {
            quote! {}
        }
    };

    let (ref_name, mut_name) = (companions.ref_name(), companions.mut_name());
    let impl_generics = generics.adata_impl();
    let ty_generics = generics.adata_ty();
    let where_clause = generics.adata_where_flattening(flattened_types(fields));
    let accessor_ty = generics.accessor_ty();
    let checked = names_checked(checks, generics);

    // Without a flattened field, the `load` goes down into the value: it has nothing to note.
    let comes_back = any(flattened_types(fields), &quote! { COMES_BACK });
    let noted = comes_back
        .is_some()
        .then(|| loading::noted_or_failed(&loading::own_constant()));
    let comes_back = comes_back.unwrap_or_else(|| quote! { false });

    let stored = stored::of_struct(fields);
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
    let container = container_checked(
        &quote! { <Self as ::arbordb::data::AData>::MAY_BE_MISSING },
        &quote! { Object },
        &object,
    );

    quote! {
        #[automatically_derived]
        impl #impl_generics ::arbordb::data::AData for #name #ty_generics #where_clause {
            type Ref<'__t> = #ref_name #accessor_ty;
            type Mut<'__t> = #mut_name #accessor_ty;

            #stored
            const COMES_BACK: ::core::primitive::bool = #comes_back;
            #missing

            fn store<__W: ::arbordb::access::Writer>(
                &self,
                __writer: &__W,
                __at: &::arbordb::path::VPath,
            ) -> ::arbordb::AdbResult<()> {
                #checked
                ::arbordb::access::Writer::ensure_container(__writer, __at, false)?;
                #(#stores)*

                ::core::result::Result::Ok(())
            }

            fn load<__R: ::arbordb::access::Reader>(
                __reader: &__R,
                __at: &::arbordb::path::VPath,
            ) -> ::arbordb::AdbResult<Self> {
                #checked
                #noted
                #within_reach
                #container
                ::core::result::Result::Ok(Self {
                    #(#loads)*
                })
            }

            #encode_node
        }
    }
}

/// The expression that borrows the value of `field` from the struct.
/// A `packed` struct may hold a field at an address that no reference takes: it is copied out first,
/// as the derives of the standard library do, and Serde's, which refuses a field whose type is not `Copy`.
///
/// The whole expression stands at the field in the definition, and so does the name of the field in it
/// (`derived`, where an expression at the place of the derive has `used`):
/// the error about a field that cannot be copied out points at the field.
fn borrowed(field: &Field, packed: bool) -> TokenStream {
    let ident = derived(field.ident());

    if packed {
        return quote_spanned! { ident.span() => &{ self.#ident } };
    }

    quote_spanned! { ident.span() => &self.#ident }
}
