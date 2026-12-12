//! Store codegen for enum variants, per representation.

use super::variant::VariantInfo;
use crate::enums::repr::EnumRepr;
use proc_macro2::TokenStream;
use quote::{format_ident, quote};
use syn::{Fields, Ident};

/// The first statement of `store`: it vacates the place of the vnode at `at`,
/// so that no field of another variant survives a change.
///
/// The vnode is removed, but an element of a list is replaced by a `Null` leaf instead,
/// since removing it would shift the elements after it, and the variant would then land on the next one.
/// Nothing is written where no element is yet, as in a list that `store` builds:
/// the variant's first write there adds it.
///
/// It is not the `access::replacement::vacate` of `arbordb`, which an accessor operation runs to offer its vnode:
/// that one writes the `Null` leaf even where no element is yet, since its write carries the vnode on offer,
/// which a cursor takes there.
pub(super) fn vacate() -> TokenStream {
    quote! {
        if ::core::matches!(
            ::arbordb::path::VPath::last(at),
            ::core::option::Option::Some(::arbordb::path::Segment::Index(_))
        ) {
            if ::arbordb::access::Reader::exists_at(writer, at)? {
                ::arbordb::access::Writer::put_scalar(writer, at, ::arbordb::data::Scalar::Null)?;
            }
        } else {
            ::arbordb::access::Writer::remove(writer, at)?;
        }
    }
}

/// The `match self` store arm for one variant (External / Adjacent / Untagged;
/// Internal is dispatched to [`internal_store_arm`]).
pub(super) fn store_arm(info: &VariantInfo, repr: &EnumRepr) -> TokenStream {
    if let EnumRepr::Internal {
        ..
    } = repr
    {
        return internal_store_arm(info, repr);
    }

    let id = info.ident();
    let tag = info.tag();
    let tag_store = repr.tag_store(tag);
    let base = repr.payload_base_store(tag);

    match info.fields() {
        Fields::Unit => {
            let unit_body = repr.unit_store(tag);

            quote! {
                Self::#id => {
                    #unit_body
                }
            }
        }
        Fields::Unnamed(fields) if fields.unnamed.len() == 1 => quote! {
            Self::#id(inner) => {
                #tag_store
                ::arbordb::data::AData::store(inner, writer, &#base)?;
            }
        },
        Fields::Unnamed(fields) => {
            let binds: Vec<Ident> = (0..fields.unnamed.len()).map(|i| format_ident!("f{i}")).collect();
            let stores = binds.iter().enumerate().map(|(index, bind)| {
                let index = index as u64;

                quote! {
                    ::arbordb::data::AData::store(#bind, writer, &payload.child_index(#index))?;
                }
            });

            quote! {
                Self::#id(#(#binds),*) => {
                    #tag_store
                    let payload = #base;
                    ::arbordb::access::Writer::ensure_container(writer, &payload, true)?;
                    #(#stores)*
                }
            }
        }
        Fields::Named(fields) => {
            let names: Vec<&Ident> = fields.named.iter().map(|f| f.ident.as_ref().unwrap()).collect();
            let name_strs: Vec<String> = names.iter().map(|n| n.to_string()).collect();

            quote! {
                Self::#id { #(#names),* } => {
                    #tag_store
                    let payload = #base;
                    ::arbordb::access::Writer::ensure_container(writer, &payload, false)?;
                    #( ::arbordb::data::AData::store(#names, writer, &payload.child_name(#name_strs))?; )*
                }
            }
        }
    }
}

/// Internal tagging: the tag plus the payload flattened into a single object at
/// `at`; tuple/newtype elements are keyed by their decimal index.
fn internal_store_arm(info: &VariantInfo, repr: &EnumRepr) -> TokenStream {
    let id = info.ident();
    let tag_store = repr.tag_store(info.tag());

    match info.fields() {
        Fields::Unit => quote! {
            Self::#id => {
                #tag_store
            }
        },
        Fields::Unnamed(fields) => {
            let binds: Vec<Ident> = (0..fields.unnamed.len()).map(|i| format_ident!("f{i}")).collect();
            let stores = binds.iter().enumerate().map(|(index, bind)| {
                let key = index.to_string();

                quote! {
                    ::arbordb::data::AData::store(#bind, writer, &at.child_name(#key))?;
                }
            });

            quote! {
                Self::#id(#(#binds),*) => {
                    #tag_store
                    #(#stores)*
                }
            }
        }
        Fields::Named(fields) => {
            let names: Vec<&Ident> = fields.named.iter().map(|f| f.ident.as_ref().unwrap()).collect();
            let name_strs: Vec<String> = names.iter().map(|n| n.to_string()).collect();

            quote! {
                Self::#id { #(#names),* } => {
                    #tag_store
                    #( ::arbordb::data::AData::store(#names, writer, &at.child_name(#name_strs))?; )*
                }
            }
        }
    }
}
