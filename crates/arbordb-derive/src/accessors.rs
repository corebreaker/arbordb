//! Codegen for the read (`ArborXxx`) and write (`ArborXxxMut`) accessor types.
//!
//! An accessor pairs a shared cursor with a base `VPath`. A getter is
//! **infallible** — it just clones the cursor and extends the path (no I/O); the
//! read happens later on the returned accessor (`.get()` on a leaf, a nested
//! getter, …). This is the ArborDb difference from StratoDb: navigation is by
//! `VPath`, so no per-vnode key is resolved or stored.

use crate::{
    companions::Companions,
    derived_name::derived,
    field_code::data,
    fields::Field,
    generics::Generics,
    place::{as_trait, on_type},
    vpath::child_name,
};
use proc_macro2::TokenStream;
use quote::{format_ident, quote, quote_spanned};
use syn::{ext::IdentExt, Visibility};

/// Generates both accessor types of the struct `type_name`, their getters, and their trait impls.
/// Each type and each getter is documented, since a public struct has public ones,
/// which a crate that asks for documentation (`missing_docs`) would lack.
pub(crate) fn accessors(
    type_name: &str,
    vis: &Visibility,
    companions: &Companions,
    fields: &[Field],
    generics: &Generics,
) -> TokenStream {
    let ref_getters = fields.iter().filter(|field| field.attrs().in_shape()).map(|field| {
        let getter = derived(field.ident());
        let ty = field.ty();
        let data = data(ty);
        let accessor = quote_spanned! { on_type(ty) => #data::Ref<'__t> };
        let opened = as_trait(&accessor, quote! { ::arbordb::data::ARef<'__t> }, ty);
        let doc = format!("The read accessor of the field `{}`.", field.ident().unraw());
        let base = base(field);
        let body = quote_spanned! { on_type(ty) =>
            #opened::open(::core::clone::Clone::clone(&self.reader), #base)
        };

        quote! {
            #[doc = #doc]
            #vis fn #getter(&self) -> #accessor {
                #body
            }
        }
    });

    let mut_getters = fields.iter().filter(|field| field.attrs().in_shape()).map(|field| {
        let getter = format_ident!("{}_mut", derived(field.ident()));
        let ty = field.ty();
        let data = data(ty);
        let accessor = quote_spanned! { on_type(ty) => #data::Mut<'__t> };
        let opened = as_trait(&accessor, quote! { ::arbordb::data::AMut<'__t> }, ty);
        let doc = format!("The write accessor of the field `{}`.", field.ident().unraw());
        let base = base(field);
        let body = quote_spanned! { on_type(ty) =>
            #opened::open(::core::clone::Clone::clone(&self.writer), #base)
        };

        quote! {
            #[doc = #doc]
            #vis fn #getter(&self) -> #accessor {
                #body
            }
        }
    });

    let (ref_name, mut_name) = (companions.ref_name(), companions.mut_name());
    let accessor_impl = generics.accessor_impl();
    let accessor_ty = generics.accessor_ty();
    let accessor_where = generics.accessor_where();
    let phantom_field = generics.phantom_field();
    let phantom_init = generics.phantom_init();
    let ref_doc = format!("The read accessor of `{type_name}`, which opens those of its fields.");
    let mut_doc = format!("The write accessor of `{type_name}`, which opens those of its fields.");

    quote! {
        #[doc = #ref_doc]
        #vis struct #ref_name #accessor_impl #accessor_where {
            reader: ::std::sync::Arc<dyn ::arbordb::access::Reader + '__t>,
            base:   ::arbordb::path::VPath,
            #phantom_field
        }

        impl #accessor_impl #ref_name #accessor_ty #accessor_where {
            #(#ref_getters)*
        }

        impl #accessor_impl ::arbordb::data::ARef<'__t> for #ref_name #accessor_ty #accessor_where {
            fn open(
                __reader: ::std::sync::Arc<dyn ::arbordb::access::Reader + '__t>,
                __base: ::arbordb::path::VPath,
            ) -> Self {
                Self {
                    reader: __reader,
                    base: __base,
                    #phantom_init
                }
            }
        }

        impl #accessor_impl ::arbordb::data::AIdentifiable for #ref_name #accessor_ty #accessor_where {
            fn path(&self) -> &::arbordb::path::VPath {
                &self.base
            }
        }

        #[doc = #mut_doc]
        #vis struct #mut_name #accessor_impl #accessor_where {
            writer: ::std::sync::Arc<dyn ::arbordb::access::Writer + '__t>,
            base:   ::arbordb::path::VPath,
            #phantom_field
        }

        impl #accessor_impl #mut_name #accessor_ty #accessor_where {
            #(#mut_getters)*
        }

        impl #accessor_impl ::arbordb::data::AMut<'__t> for #mut_name #accessor_ty #accessor_where {
            fn open(
                __writer: ::std::sync::Arc<dyn ::arbordb::access::Writer + '__t>,
                __base: ::arbordb::path::VPath,
            ) -> Self {
                Self {
                    writer: __writer,
                    base: __base,
                    #phantom_init
                }
            }
        }

        impl #accessor_impl ::arbordb::data::AIdentifiable for #mut_name #accessor_ty #accessor_where {
            fn path(&self) -> &::arbordb::path::VPath {
                &self.base
            }
        }
    }
}

/// The base path of the accessor of `field`, an expression of type `VPath`: the child of the accessor's own at its
/// name, or the accessor's own for a flattened field, which shares the vnode of its parent.
fn base(field: &Field) -> TokenStream {
    let parent = quote! { &self.base };

    if field.attrs().is_flatten() {
        return quote! { ::core::clone::Clone::clone(#parent) };
    }

    child_name(&parent, field.name())
}
