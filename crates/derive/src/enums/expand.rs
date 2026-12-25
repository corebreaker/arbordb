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
    companions::Companions,
    derived_name::derived_vis,
    enums::{repr::EnumRepr, store::store_body},
    field_code::any,
    flatten::{check_constants, names_checked},
    generics::Generics,
    desc::desc_enum,
    loading,
    missing::{self, may_one_be_missing},
    path_name,
    refusal,
};

use proc_macro2::TokenStream;
use quote::quote;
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
    let companions = Companions::of(name);
    let (ref_name, mut_name) = (companions.ref_name(), companions.mut_name());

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

    let scalar = |constant| scalar(&variants, &repr, &constant);
    let (scalar, scalar_or_delegated) = (scalar(quote! { SCALAR }), scalar(quote! { SCALAR_OR_DELEGATED }));
    let comes_back = comes_back(&variants, &repr);
    let missing = missing::constants(|constant| may_be_missing(&variants, &repr, constant), None);

    let store_body = store_body(&variants, &repr);
    let load_body = load_body(
        &variants,
        &repr,
        container,
        other_variant.as_ref(),
        comes_back.is_some(),
    );
    let comes_back = comes_back.unwrap_or_else(|| quote! { false });
    let variant_names: Vec<String> = variants.iter().map(|info| info.tag().to_string()).collect();

    let impl_generics = generics.adata_impl();
    let ty_generics = generics.adata_ty();
    let accessor_ty = generics.accessor_ty();

    let adata = quote! {
        #[automatically_derived]
        impl #impl_generics ::arbordb::data::AData for #name #ty_generics #where_clause {
            type Ref<'__t> = #ref_name #accessor_ty;
            type Mut<'__t> = #mut_name #accessor_ty;

            const SCALAR: ::core::primitive::bool = #scalar;
            const SCALAR_OR_DELEGATED: ::core::primitive::bool = #scalar_or_delegated;
            const COMES_BACK: ::core::primitive::bool = #comes_back;
            #missing

            fn store<__W: ::arbordb::access::Writer>(
                &self,
                __writer: &__W,
                __at: &::arbordb::path::VPath,
            ) -> ::arbordb::AdbResult<()> {
                #checked
                #store_body
            }

            fn load<__R: ::arbordb::access::Reader>(
                __reader: &__R,
                __at: &::arbordb::path::VPath,
            ) -> ::arbordb::AdbResult<Self> {
                #checked
                #load_body
            }
        }
    };

    let accessors = accessors(&type_name, vis, &companions, &repr, container, generics);
    let desc = desc_enum(vis, companions.desc_name(), &type_name, &variant_names);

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

/// The value of `constant`, the enum's `AData::SCALAR` or `AData::SCALAR_OR_DELEGATED`, an expression of type `bool`:
/// whether it may store a scalar other than `Null` at its vnode, which an index column on a field that holds it reads.
/// A tagged enum never does: it stores an object, whatever its variant, a unit one included,
/// that holds the payload under the tag (external), or beside a field that holds the tag (internal, adjacent).
/// An untagged one stores the payload of its variant bare: it may where one of its variants stores its element bare
/// ([`VariantInfo::bare_element`]), and the element's type may, by the same constant,
/// or a function of the user's own stores it (`store_with`, `with`), which may store anything.
fn scalar(variants: &[VariantInfo], repr: &EnumRepr, constant: &TokenStream) -> TokenStream {
    if !repr.is_untagged() {
        return quote! { false };
    }

    let elements: Vec<&Element> = variants.iter().filter_map(VariantInfo::bare_element).collect();

    if elements.iter().any(|element| element.attrs().store_fn().is_some()) {
        return quote! { true };
    }

    any(elements.iter().map(|element| element.ty()), constant).unwrap_or_else(|| quote! { false })
}

/// The value of the enum's `AData::COMES_BACK`, an expression of type `bool`:
/// whether its `load` may come back to it, at the vnode that it was given, through a type that it loads there.
/// `None` where it loads none there, but goes down into the value ([`loading`]).
///
/// An untagged enum loads there the element that a newtype variant stores bare ([`VariantInfo::bare_element`]),
/// by the `load` of its type, or by a function of the user's own (`load_with`, `with`), which may lead anywhere.
/// It loads there as well each flattened field of a struct variant, as an internally tagged one does.
/// Any other enum holds the payload of its variants at a child of its vnode.
fn comes_back(variants: &[VariantInfo], repr: &EnumRepr) -> Option<TokenStream> {
    if !repr.is_in_place() {
        return None;
    }

    let bare: Vec<&Element> = variants
        .iter()
        .filter(|_| repr.is_untagged())
        .filter_map(VariantInfo::bare_element)
        .filter(|element| element.attrs().loads_from_node())
        .collect();

    if bare.iter().any(|element| element.attrs().load_fn().is_some()) {
        return Some(quote! { true });
    }

    let types = bare
        .iter()
        .map(|element| element.ty())
        .chain(variants.iter().flat_map(VariantInfo::flattened_types));

    any(types, &quote! { COMES_BACK })
}

/// The value of `constant`, the enum's `AData::MAY_BE_MISSING` or `AData::MAY_BE_MISSING_OR_DELEGATED`,
/// an expression of type `bool`: whether its `load` may give a value where nothing stands.
/// A tagged enum never does: it needs its tag.
/// An untagged one tries a variant on a vnode of the kind that it stores, but for a newtype variant that loads its
/// element ([`VariantInfo::bare_element`]), which may load from nothing ([`may_one_be_missing`]), by the same constant.
/// It always ends there (`AData::MAY_NOT_END`): it does not try one that may lead back to it ([`untagged_arm`]).
fn may_be_missing(variants: &[VariantInfo], repr: &EnumRepr, constant: &TokenStream) -> TokenStream {
    if !repr.is_untagged() {
        return quote! { false };
    }

    let elements = variants.iter().filter_map(VariantInfo::bare_element);

    may_one_be_missing(elements.map(Element::part), constant)
}

/// The body of the `load` fn: try-each-in-order for untagged, else a tag match
/// with a catch-all (the `other` variant or a "no match" error).
/// Where it `may_come_back`, it notes itself first ([`loading`]):
/// where it runs already, an untagged enum tries no variant, and any other fails.
fn load_body(
    variants: &[VariantInfo],
    repr: &EnumRepr,
    container: &ContainerAttrs,
    other_variant: Option<&Ident>,
    may_come_back: bool,
) -> TokenStream {
    if repr.is_untagged() {
        let attempts = variants.iter().map(|info| untagged_arm(info, repr));
        let mut attempts = quote! { #(#attempts)* };
        let expecting = container.expecting();

        if may_come_back {
            let noted = loading::noted(&loading::own_constant());

            attempts = quote! {
                if let ::core::option::Option::Some(__loading) = #noted {
                    #attempts
                }
            };
        }

        return quote! {
            let mut __attempts = <::arbordb::data::Attempts as ::core::default::Default>::default();
            #attempts

            ::core::result::Result::Err(
                ::arbordb::data::Attempts::into_error(__attempts, __reader, __at, #expecting)
            )
        };
    }

    let noted = may_come_back.then(|| loading::noted_or_failed(&loading::own_constant()));
    let tag_load = repr.tag_load(container, quote! { __reader }, quote! { __at });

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
            let error = container.no_variant(&quote! { __at }, &quote! { ::core::option::Option::Some(__tag) });

            quote! {
                _ => ::core::result::Result::Err(#error),
            }
        }
    };

    quote! {
        #noted
        let __tag = #tag_load?;

        match ::std::string::String::as_str(&__tag) {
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
    companions: &Companions,
    repr: &EnumRepr,
    container: &ContainerAttrs,
    generics: &Generics,
) -> TokenStream {
    let ref_variant = repr.tag_load(container, quote! { &self.reader }, quote! { &self.base });
    let mut_variant = repr.tag_load(container, quote! { &self.writer }, quote! { &self.base });

    let (ref_name, mut_name) = (companions.ref_name(), companions.mut_name());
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
            /// The active variant's tag name.
            #vis fn variant(&self) -> ::arbordb::AdbResult<::std::string::String> {
                #mut_variant
            }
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
