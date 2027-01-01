//! Codegen for a delegated `AData` impl: `#[arbor(from / into / try_from = "U")]`.
//!
//! The value is stored entirely AS a target type `U` (`into`) and rebuilt from a
//! `U` on load (`from`, infallible, or `try_from`, fallible). This bypasses the
//! usual per-field / per-variant shredding — the shape of the type is never stored,
//! so structs of any kind, enums and unions are all accepted. No `ArborXxx` /
//! `ArborXxxDesc` is generated; the accessors ARE `U`'s,
//! and so is `AData::STORED`: an index column on a field of the type reads what `U` stores,
//! or goes through it to a field of `U`. The `encode_node` of the type is that of `U` too.
//!
//! `U` may hold the type in its turn, at its own vnode, as an untagged enum does in a newtype variant,
//! or below it, as a struct does in a field.
//! So the constants of the type read none of `U` that may read them back, which the compiler refuses (E0391):
//! `STORED` takes the one of `U` that stops at a type stored as another one (`AData::STORED_OR_DELEGATED`),
//! as `AData::MAY_BE_MISSING` does (`AData::MAY_BE_MISSING_OR_DELEGATED`),
//! and `AData::COMES_BACK` and `AData::MAY_NOT_END` are `true`, whatever `U` is.
//! The `load` of the type notes itself where that of `U` may lead back to it (`loading`).
//!
//! So the type takes no attribute that describes how it would be stored itself ([`refuse_layout`]):
//! its `rename_all`, `tag`, `content`, `untagged`, `expecting` and `index`,
//! and any `#[arbor(...)]` on one of its variants or fields, fail to compile, each where it is written.
//! Its `bound` still bounds the impl of a generic type.
//!
//! The code that asks something of the other type, or a conversion between the two,
//! stands at the attribute that names it, where the compiler then reports what is missing (`place`).

use proc_macro2::TokenStream;
use quote::{quote, quote_spanned};
use syn::{Attribute, Data, DeriveInput, Error, Field, Result as SynResult};

use crate::{
    attr::{
        table::{unused_on_type, TypeShape, STORED_AS_ANOTHER},
        ContainerAttrs,
    },
    encoding::encode_node,
    generics::Generics,
    loading,
    place::on,
    refusal,
};

/// Expands a delegated `AData` impl for a container carrying `from`/`into`/`try_from`.
pub(crate) fn convert_impl(
    input: &DeriveInput,
    container: &ContainerAttrs,
    generics: &Generics,
) -> SynResult<TokenStream> {
    let name = &input.ident;

    // Another type is stored in place of this one: no attribute that describes how this one would be stored applies.
    refuse_layout(input, container, generics)?;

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
    let (source, load_body) = match (container.load_from(), container.try_load_from()) {
        (Some(_), Some(try_ty)) => {
            // no-coverage:start — attribute-validation error (invalid input never compiles)
            return Err(Error::new_spanned(
                try_ty,
                "`from` and `try_from` are mutually exclusive",
            ));
            // no-coverage:stop
        }

        (Some(from_ty), None) => (
            from_ty,
            quote_spanned! { on(from_ty) =>
                let __value: #from_ty = <#from_ty as ::arbordb::data::AData>::load(__reader, __at)?;

                ::core::result::Result::Ok(::core::convert::From::from(__value))
            },
        ),

        (None, Some(try_ty)) => (
            try_ty,
            quote_spanned! { on(try_ty) =>
                let __value: #try_ty = <#try_ty as ::arbordb::data::AData>::load(__reader, __at)?;

                ::core::result::Result::map_err(
                    <Self as ::core::convert::TryFrom<#try_ty>>::try_from(__value),
                    |__error| ::arbordb::AdbError::Conversion(::std::string::ToString::to_string(&__error)),
                )
            },
        ),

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

    let accessors = quote_spanned! { on(into_ty) =>
        type Ref<'__t> = <#into_ty as ::arbordb::data::AData>::Ref<'__t>;
        type Mut<'__t> = <#into_ty as ::arbordb::data::AData>::Mut<'__t>;

        const STORED: ::arbordb::data::Stored = <#into_ty as ::arbordb::data::AData>::STORED_OR_DELEGATED;
        const STORED_OR_DELEGATED: ::arbordb::data::Stored = ::arbordb::data::Stored::Any;
    };
    let target = quote_spanned! { on(into_ty) =>
        let __target: #into_ty = ::core::convert::Into::into(::core::clone::Clone::clone(self));
    };
    let store_body = quote_spanned! { on(into_ty) =>
        #target

        <#into_ty as ::arbordb::data::AData>::store(&__target, __writer, __at)
    };
    let encode_node = encode_node(&quote_spanned! { on(into_ty) =>
        #target

        <#into_ty as ::arbordb::data::AData>::encode_node(&__target, __enc)
    });

    let may_come_back = quote_spanned! { on(source) => <#source as ::arbordb::data::AData>::COMES_BACK };
    let may_be_missing = quote_spanned! { on(source) =>
        const MAY_BE_MISSING: ::core::primitive::bool =
            <#source as ::arbordb::data::AData>::MAY_BE_MISSING_OR_DELEGATED;
        const MAY_BE_MISSING_OR_DELEGATED: ::core::primitive::bool = true;
    };
    let noted = loading::noted_or_failed(&may_come_back);

    Ok(quote! {
        #[automatically_derived]
        impl #impl_generics ::arbordb::data::AData for #name #ty_generics #where_clause {
            #accessors
            #may_be_missing

            fn store<__W: ::arbordb::access::Writer>(
                &self,
                __writer: &__W,
                __at: &::arbordb::path::VPath,
            ) -> ::arbordb::AdbResult<()> {
                #store_body
            }

            fn load<__R: ::arbordb::access::Reader>(
                __reader: &__R,
                __at: &::arbordb::path::VPath,
            ) -> ::arbordb::AdbResult<Self> {
                #noted
                #load_body
            }

            #encode_node
        }
    })
}

/// Refuses each attribute that a type stored as another one has no use for, all of them at once:
/// a key of the container's that describes how the type itself is stored, or indexed ([`unused_on_type`]),
/// and any `#[arbor(...)]` on one of its variants or fields, a known attribute and an unknown one alike,
/// since none of them would apply.
fn refuse_layout(input: &DeriveInput, container: &ContainerAttrs, generics: &Generics) -> SynResult<()> {
    let mut refusals = unused_on_type(container, TypeShape::Delegated, generics);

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

    refusal::all(refusals)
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
            format!("`#[arbor(...)]` does not apply to {site} of {STORED_AS_ANOTHER}"),
        ));
        // no-coverage:stop
    }
}
