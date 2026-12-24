//! Top-level `#[derive(AData)]` expansion for enums: the `AData` impl (store
//! dispatch + load body per representation), the minimal `variant()`-only
//! accessors, and the descriptor.

use super::{
    element::{self, Element},
    shape::Shape,
    variant::VariantInfo,
    load::{load_arm, untagged_arm},
    tags::distinct_tags,
};

use crate::{
    attr::{
        table::{unused_on_type, unused_on_variant, TypeShape},
        ContainerAttrs,
        VariantAttrs,
    },
    derived_name::{derived, derived_vis},
    enums::{repr::EnumRepr, store},
    flatten::{check_constants, names_checked},
    generics::Generics,
    desc::desc_enum,
    path_name,
    refusal,
};

use proc_macro2::TokenStream;
use quote::{format_ident, quote};
use syn::{ext::IdentExt, DataEnum, DeriveInput, Error, Ident, LitStr, Result as SynResult, Variant, Visibility};

/// Expands `#[derive(AData)]` for an enum into its impl, accessors, and descriptor.
pub(crate) fn expand_enum(
    input: &DeriveInput,
    data: &DataEnum,
    container: &ContainerAttrs,
    generics: &Generics,
) -> SynResult<TokenStream> {
    let name = &input.ident;
    let vis = &derived_vis(&input.vis);
    let type_name = name.unraw().to_string();
    let own_name = derived(name);
    let ref_name = format_ident!("Arbor{}", own_name);
    let mut_name = format_ident!("Arbor{}Mut", own_name);
    let desc_name = format_ident!("Arbor{}Desc", own_name);

    let repr = EnumRepr::from_container(container);
    let variants = variants(input, data, container, generics, &repr)?;
    let other_variant = other_variant(&variants)?;
    distinct_tags(&variants, &repr)?;
    payload_beside_tag(&variants, &repr)?;

    // The flattened fields of the struct variants: the impls require each type to be `AFlatten`,
    // and its names may meet neither those of the variant's other fields, nor the tag under internal tagging.
    let where_clause = generics.adata_where_flattening(variants.iter().flat_map(VariantInfo::flattened_types));
    let checks: Vec<TokenStream> = variants.iter().flat_map(|info| info.checks(&repr)).collect();
    let checked = names_checked(&checks, generics);
    let constants = check_constants(name, generics, &where_clause, &checks);

    let scalar = scalar(&variants, &repr);
    let store_arms = variants.iter().map(|info| store::store_arm(info, &repr));
    let vacate = store::vacate();
    let store_prelude = repr.store_prelude();
    let load_body = load_body(&variants, &repr, container, other_variant.as_ref());
    let variant_names: Vec<String> = variants.iter().map(|info| info.tag().to_string()).collect();

    let impl_generics = generics.adata_impl();
    let ty_generics = generics.adata_ty();
    let accessor_ty = generics.accessor_ty();

    let adata = quote! {
        #[automatically_derived]
        impl #impl_generics ::arbordb::data::AData for #name #ty_generics #where_clause {
            type Ref<'__t> = #ref_name #accessor_ty;
            type Mut<'__t> = #mut_name #accessor_ty;

            const SCALAR: bool = #scalar;

            fn store<__W: ::arbordb::access::Writer>(
                &self,
                writer: &__W,
                at: &::arbordb::path::VPath,
            ) -> ::arbordb::AdbResult<()> {
                #checked
                #vacate
                #store_prelude

                match self {
                    #(#store_arms)*
                }

                ::core::result::Result::Ok(())
            }

            fn load<__R: ::arbordb::access::Reader>(
                reader: &__R,
                at: &::arbordb::path::VPath,
            ) -> ::arbordb::AdbResult<Self> {
                #checked
                #load_body
            }
        }
    };

    let accessors = accessors(&type_name, vis, &ref_name, &mut_name, &repr, generics);
    let desc = desc_enum(vis, &desc_name, &type_name, &variant_names);

    Ok(quote! {
        #adata
        #constants
        #accessors
        #desc
    })
}

/// The variants of the enum `input`, each with its attributes, and those of its payload, parsed,
/// unless the enum holds an attribute that does nothing where it is written (`attr::table`),
/// or a name that no path carries: every such one is then refused, at once.
fn variants<'a>(
    input: &DeriveInput,
    data: &'a DataEnum,
    container: &ContainerAttrs,
    generics: &Generics,
    repr: &EnumRepr,
) -> SynResult<Vec<VariantInfo<'a>>> {
    let tagging = repr.tagging();
    let attrs = refusal::gather(data.variants.iter().map(|variant| VariantAttrs::parse(&variant.attrs)))?;
    let shape = TypeShape::Enum(tagging, attrs.iter().any(VariantAttrs::other));

    let mut refusals = unused_on_type(container, shape, generics);
    refusals.extend(repr.names_refused(container, &input.ident));

    for (variant, attrs) in data.variants.iter().zip(&attrs) {
        refusals.extend(unused_on_variant(attrs, tagging, &variant.fields));

        if repr.is_external() {
            refusals.extend(tags_refused(variant, attrs));
        }
    }

    let payloads = refusal::gather(
        data.variants
            .iter()
            .map(|variant| Shape::parse(&variant.fields, tagging)),
    );
    let ((), payloads) = refusal::both(refusal::all(refusals), payloads)?;

    let variants = data
        .variants
        .iter()
        .zip(attrs)
        .zip(payloads)
        .map(|((variant, attrs), payload)| {
            let tag = attrs.rename().map(LitStr::value).unwrap_or_else(|| {
                container
                    .rename_all
                    .apply_to_variant(&variant.ident.unraw().to_string())
            });

            VariantInfo::new(variant, tag, attrs.aliases().to_vec(), attrs.other(), payload)
        });

    Ok(variants.collect())
}

/// The refusals of the `rename` and of each alias of `variant`, whose attributes are `attrs`,
/// that a path cannot carry as one name, each pointing at the name (see [`path_name`]):
/// external tagging stores the payload of a variant at the name of its tag, and loads it from the name it finds,
/// its tag or an alias, so a variant stored at `.` or `..` would land in the object of the enum, or in its parent.
/// The tag that `rename_all` gives a variant is always a name that a path carries;
/// under any other tagging, a tag is a value, rather than a name, or is not stored at all.
fn tags_refused(variant: &Variant, attrs: &VariantAttrs) -> Vec<Error> {
    let ident = &variant.ident;
    let mut refusals = Vec::new();

    if let Some(rename) = attrs.rename() {
        refusals.extend(path_name::refusal(
            rename,
            format_args!("variant `{ident}` is stored at"),
        ));
    }

    for alias in attrs.aliases() {
        refusals.extend(path_name::refusal(
            alias,
            format_args!("variant `{ident}` has the alias"),
        ));
    }

    refusals
}

/// The identifier of the `#[arbor(other)]` catch-all, if one of `variants` is, or the refusal of a second one.
/// It is a unit variant of a tagged enum, since the table of attributes refuses `other` on any other.
fn other_variant(variants: &[VariantInfo]) -> SynResult<Option<Ident>> {
    let mut others = variants.iter().filter(|info| info.other());

    match (others.next(), others.next()) {
        (None, _) => Ok(None),
        // no-coverage:start — attribute-validation error (invalid input never compiles)
        (Some(_), Some(second)) => Err(Error::new(
            second.ident().span(),
            "at most one variant may be `#[arbor(other)]`",
        )),
        // no-coverage:stop
        (Some(first), None) => Ok(Some(first.used_ident())),
    }
}

/// Rejects, under internal tagging, a variant whose payload stores a field at the name of the tag:
/// a field of a struct variant stored there, by its identifier or its `rename`,
/// or an element of a tuple variant keyed by its position (`"0"`, `"1"`, …) when the tag is one.
/// The payload shares the object of the tag, which holds one vnode per name, so the field would replace the tag.
/// It rejects as well a field of a struct variant with an alias at the name of the tag, pointing at the alias:
/// where the field is missing, it would load the tag.
/// A field of a struct that a flattened field holds is checked in a constant (`flatten::tag_checks`).
fn payload_beside_tag(variants: &[VariantInfo], repr: &EnumRepr) -> SynResult<()> {
    let EnumRepr::Internal {
        tag,
    } = repr
    else {
        return Ok(());
    };

    for info in variants {
        match info.shape() {
            Shape::Unit => {}
            Shape::Tuple(elements) => element::beside_tag(elements, info.ident(), tag)?,
            Shape::Named(fields) => {
                let clash = fields
                    .iter()
                    .find(|field| field.is_stored_at_name() && field.name() == tag);

                if let Some(field) = clash {
                    // no-coverage:start — attribute-validation error (invalid input never compiles)
                    return Err(Error::new(
                        field.ident().span(),
                        format!(
                            "field `{}` of variant `{}` is stored at the name of the tag \"{tag}\", \
                             which it would replace",
                            field.ident(),
                            info.ident(),
                        ),
                    ));
                    // no-coverage:stop
                }

                let aliased = fields
                    .iter()
                    .flat_map(|field| field.attrs().aliases().iter().map(move |alias| (field, alias)))
                    .find(|(_, alias)| alias.value() == *tag);

                if let Some((field, alias)) = aliased {
                    // no-coverage:start — attribute-validation error (invalid input never compiles)
                    return Err(Error::new(
                        alias.span(),
                        format!(
                            "field `{}` of variant `{}` has the alias \"{tag}\", the name of the tag: \
                             where `{}` is missing, it would load the tag",
                            field.ident(),
                            info.ident(),
                            field.ident(),
                        ),
                    ));
                    // no-coverage:stop
                }
            }
        }
    }

    Ok(())
}

/// The value of the enum's `AData::SCALAR`, an expression of type `bool`:
/// whether it may store a scalar other than `Null` at its vnode, which an index column on a field that holds it reads.
/// A tagged enum never does: it stores an object, whatever its variant, a unit one included,
/// that holds the payload under the tag (external), or beside a field that holds the tag (internal, adjacent).
/// An untagged one stores the payload of its variant bare: it may where one of its variants stores its element bare
/// ([`VariantInfo::bare_element`]), and the element's type may (`AData::SCALAR`),
/// or a function of the user's own stores it (`store_with`, `with`), which may store anything.
fn scalar(variants: &[VariantInfo], repr: &EnumRepr) -> TokenStream {
    if !repr.is_untagged() {
        return quote! { false };
    }

    let elements: Vec<&Element> = variants.iter().filter_map(VariantInfo::bare_element).collect();

    if elements.iter().any(|element| element.attrs().store_fn().is_some()) {
        return quote! { true };
    }

    if elements.is_empty() {
        return quote! { false };
    }

    let types = elements.iter().map(|element| element.ty());

    quote! { #(<#types as ::arbordb::data::AData>::SCALAR)||* }
}

/// The body of the `load` fn: try-each-in-order for untagged, else a tag match
/// with a catch-all (the `other` variant or a "no match" error).
fn load_body(
    variants: &[VariantInfo],
    repr: &EnumRepr,
    container: &ContainerAttrs,
    other_variant: Option<&Ident>,
) -> TokenStream {
    if repr.is_untagged() {
        let attempts = variants.iter().map(|info| untagged_arm(info, repr));
        let error = container.no_match_error(quote! { ::std::format!("no untagged variant matched at '{at}'") });

        return quote! {
            #(#attempts)*

            ::core::result::Result::Err(#error)
        };
    }

    let tag_load = repr.tag_load();

    // The `other` variant is the match's catch-all, so it gets no arm of its own.
    let load_arms = variants
        .iter()
        .filter(|info| !info.other())
        .map(|info| load_arm(info, repr));

    let catch_all = match other_variant {
        Some(id) => quote! {
            _ => ::core::result::Result::Ok(Self::#id),
        },
        None => {
            let error = container.no_match_error(quote! { ::std::format!("unknown enum variant tag: {__tag}") });

            quote! {
                _ => ::core::result::Result::Err(#error),
            }
        }
    };

    quote! {
        #tag_load

        match __tag.as_str() {
            #(#load_arms)*
            #catch_all
        }
    }
}

/// The minimal enum accessors: read and write cursors exposing only `variant()`
/// (the active tag). The full payload is recomposed with `load::<E>`.
/// Each is documented, as the accessors of a struct are.
fn accessors(
    type_name: &str,
    vis: &Visibility,
    ref_name: &Ident,
    mut_name: &Ident,
    repr: &EnumRepr,
    generics: &Generics,
) -> TokenStream {
    let ref_variant = repr.variant_body(quote! { self.reader });
    let mut_variant = repr.variant_body(quote! { self.writer });

    let accessor_impl = generics.accessor_impl();
    let accessor_ty = generics.accessor_ty();
    let accessor_where = generics.accessor_where();
    let phantom_field = generics.phantom_field();
    let phantom_init = generics.phantom_init();
    let ref_doc = format!("The read accessor of `{type_name}`, which reads the tag of its active variant.");
    let mut_doc = format!("The write accessor of `{type_name}`, which reads the tag of its active variant.");

    quote! {
        #[doc = #ref_doc]
        #vis struct #ref_name #accessor_impl #accessor_where {
            reader: ::std::sync::Arc<dyn ::arbordb::access::Reader + '__t>,
            base:   ::arbordb::path::VPath,
            #phantom_field
        }

        impl #accessor_impl #ref_name #accessor_ty #accessor_where {
            /// The active variant's tag name.
            #vis fn variant(&self) -> ::arbordb::AdbResult<::std::string::String> {
                #ref_variant
            }
        }

        impl #accessor_impl ::arbordb::data::ARef<'__t> for #ref_name #accessor_ty #accessor_where {
            fn open(
                reader: ::std::sync::Arc<dyn ::arbordb::access::Reader + '__t>,
                base: ::arbordb::path::VPath,
            ) -> Self {
                Self {
                    reader,
                    base,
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
            /// The active variant's tag name.
            #vis fn variant(&self) -> ::arbordb::AdbResult<::std::string::String> {
                #mut_variant
            }
        }

        impl #accessor_impl ::arbordb::data::AMut<'__t> for #mut_name #accessor_ty #accessor_where {
            fn open(
                writer: ::std::sync::Arc<dyn ::arbordb::access::Writer + '__t>,
                base: ::arbordb::path::VPath,
            ) -> Self {
                Self {
                    writer,
                    base,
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
