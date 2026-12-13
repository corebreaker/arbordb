//! Codegen for a delegated `AData` impl: `#[arbor(from / into / try_from = "U")]`.
//!
//! The value is stored entirely AS a target type `U` (`into`) and rebuilt from a
//! `U` on load (`from`, infallible, or `try_from`, fallible). This bypasses the
//! usual per-field / per-variant shredding — the shape of the type is never stored,
//! so structs of any kind, enums and unions are all accepted. No `ArborXxx` /
//! `ArborXxxDesc` is generated; the accessors ARE `U`'s.
//!
//! So the type takes no attribute that describes how it would be stored itself ([`refuse_layout`]):
//! its `rename_all`, `tag`, `content`, `untagged`, `expecting` and `index`,
//! and any `#[arbor(...)]` on one of its variants or fields, fail to compile, each where it is written.
//! Its `bound` still bounds the impl of a generic type.

use crate::{attr::ContainerAttrs, generics::Generics};
use proc_macro2::TokenStream;
use quote::quote;
use syn::{Attribute, Data, DeriveInput, Error, Field, Result as SynResult};

/// The end of the message of each refusal of [`refuse_layout`]: the type, stored as another one,
/// and why no attribute that describes how it would be stored itself applies to it.
const STORED_AS_ANOTHER: &str =
    "stored as another one (`from` / `into` / `try_from`): the other type is stored and loaded in its place";

/// Expands a delegated `AData` impl for a container carrying `from`/`into`/`try_from`.
pub(crate) fn convert_impl(
    input: &DeriveInput,
    container: &ContainerAttrs,
    generics: &Generics,
) -> SynResult<TokenStream> {
    let name = &input.ident;

    // Another type is stored in place of this one: no attribute that describes how this one would be stored applies.
    refuse_layout(input, container)?;

    // The on-disk form is the `into` target — required so the value can be stored.
    let Some(into_ty) = container.store_as() else {
        // no-coverage:start — attribute-validation error (invalid input never compiles)
        let probe = container.load_from().or(container.try_load_from()).expect("delegates");

        return Err(Error::new_spanned(
            probe,
            "`from`/`try_from` needs a matching `into` to store the value",
        ));
        // no-coverage:stop
    };

    // The load source is exactly one of `from` / `try_from`.
    let load_body = match (container.load_from(), container.try_load_from()) {
        (Some(_), Some(try_ty)) => {
            // no-coverage:start — attribute-validation error (invalid input never compiles)
            return Err(Error::new_spanned(
                try_ty,
                "`from` and `try_from` are mutually exclusive",
            ));
            // no-coverage:stop
        }

        (Some(from_ty), None) => quote! {
            let value: #from_ty = <#from_ty as ::arbordb::data::AData>::load(reader, at)?;

            ::core::result::Result::Ok(::core::convert::From::from(value))
        },

        (None, Some(try_ty)) => quote! {
            let value: #try_ty = <#try_ty as ::arbordb::data::AData>::load(reader, at)?;

            <Self as ::core::convert::TryFrom<#try_ty>>::try_from(value)
                .map_err(|e| ::arbordb::AdbError::Conversion(::std::string::ToString::to_string(&e)))
        },

        (None, None) => {
            // no-coverage:start — attribute-validation error (invalid input never compiles)
            return Err(Error::new_spanned(
                into_ty,
                "`into` needs a matching `from` or `try_from` to load the value",
            ));
            // no-coverage:stop
        }
    };

    let impl_generics = generics.adata_impl();
    let ty_generics = generics.adata_ty();
    let where_clause = generics.adata_where();

    Ok(quote! {
        #[automatically_derived]
        impl #impl_generics ::arbordb::data::AData for #name #ty_generics #where_clause {
            type Ref<'t> = <#into_ty as ::arbordb::data::AData>::Ref<'t>;
            type Mut<'t> = <#into_ty as ::arbordb::data::AData>::Mut<'t>;

            fn store<__W: ::arbordb::access::Writer>(
                &self,
                writer: &__W,
                at: &::arbordb::path::VPath,
            ) -> ::arbordb::AdbResult<()> {
                let target: #into_ty = ::core::convert::Into::into(::core::clone::Clone::clone(self));

                ::arbordb::data::AData::store(&target, writer, at)
            }

            fn load<__R: ::arbordb::access::Reader>(
                reader: &__R,
                at: &::arbordb::path::VPath,
            ) -> ::arbordb::AdbResult<Self> {
                #load_body
            }
        }
    })
}

/// Refuses each attribute that a type stored as another one has no use for, all of them at once:
/// a key of the container's that describes how the type itself is stored, or indexed ([`ContainerAttrs::layout`]),
/// and any `#[arbor(...)]` on one of its variants or fields, a known attribute and an unknown one alike,
/// since none of them would apply.
fn refuse_layout(input: &DeriveInput, container: &ContainerAttrs) -> SynResult<()> {
    let mut refusals = Vec::new();

    for key in container.layout() {
        // no-coverage:start — attribute-validation error (invalid input never compiles)
        refusals.push(Error::new_spanned(
            key,
            format!("`{key}` does not apply to a type {STORED_AS_ANOTHER}"),
        ));
        // no-coverage:stop
    }

    match &input.data {
        Data::Struct(data) => refuse_on_fields(&data.fields, &mut refusals),
        Data::Enum(data) => {
            for variant in &data.variants {
                refuse_on(&variant.attrs, "a variant", &mut refusals);
                refuse_on_fields(&variant.fields, &mut refusals);
            }
        }
        Data::Union(data) => refuse_on_fields(&data.fields.named, &mut refusals),
    }

    let mut refusals = refusals.into_iter();

    let Some(mut refused) = refusals.next() else {
        return Ok(());
    };

    // no-coverage:start — attribute-validation error (invalid input never compiles)
    refused.extend(refusals);

    Err(refused)
    // no-coverage:stop
}

/// Refuses each `#[arbor(...)]` on one of `fields`, those of a struct, of a variant or of a union.
fn refuse_on_fields<'a>(fields: impl IntoIterator<Item = &'a Field>, refusals: &mut Vec<Error>) {
    for field in fields {
        refuse_on(&field.attrs, "a field", refusals);
    }
}

/// Refuses each `#[arbor(...)]` among `attrs`, those of `site`: a variant or a field.
fn refuse_on(attrs: &[Attribute], site: &str, refusals: &mut Vec<Error>) {
    for attr in attrs.iter().filter(|attr| attr.path().is_ident("arbor")) {
        // no-coverage:start — attribute-validation error (invalid input never compiles)
        refusals.push(Error::new_spanned(
            attr,
            format!("`#[arbor(...)]` does not apply to {site} of a type {STORED_AS_ANOTHER}"),
        ));
        // no-coverage:stop
    }
}
