//! Top-level `#[derive(AData)]` expansion: dispatch on the input's shape and
//! assemble a struct's `AData` impl, accessors, descriptor, `AFlatten` and `AIndexed` impls.
//! Enums are handed off to [`enums`]; delegated conversions to [`convert`].

use crate::{
    attr::ContainerAttrs,
    generics::Generics,
    self_type::name_self,
    accessors,
    convert,
    data,
    desc,
    enums,
    fields,
    flatten,
    index,
};
use quote::format_ident;
use syn::{ext::IdentExt, Data, DeriveInput, Result as SynResult};

/// Dispatches on the input.
/// A type stored as another one (`from` / `into` / `try_from`) goes to the delegated conversion, whatever its shape;
/// any other goes to the expansion of a struct or of an enum, and a union is rejected.
/// Generics are supported via [`Generics`].
/// Each of them reads a definition where the name of the type stands for each `Self` ([`name_self`]),
/// so that it may copy the type of a field, or a bound, out of the impls of the type.
pub(super) fn expand(mut input: DeriveInput) -> SynResult<proc_macro2::TokenStream> {
    let mut container = ContainerAttrs::parse(&input.attrs)?;
    name_self(&mut input, container.bound_mut());

    let generics = Generics::analyze(&input.generics, container.bound());

    // `from`/`into`/`try_from` store the value AS a target type, bypassing shredding.
    if container.delegates() {
        return convert::convert_impl(&input, &container, &generics);
    }

    match &input.data {
        Data::Struct(_) => expand_struct(&input, &container, &generics),
        Data::Enum(data) => {
            // Index columns name a struct's fields; an enum exposes none.
            if let Some(index) = container.indexes().first() {
                // no-coverage:start — attribute-validation error (invalid input never compiles)
                return Err(syn::Error::new_spanned(
                    index.name(),
                    "`#[arbor(index(...))]` is not supported on enums",
                ));
                // no-coverage:stop
            }

            enums::expand_enum(&input, data, &container, &generics)
        }
        // no-coverage:start — a union never reaches the value model (invalid input never compiles)
        Data::Union(_) => Err(syn::Error::new_spanned(
            &input.ident,
            "#[derive(AData)] does not support unions",
        )),
        // no-coverage:stop
    }
}

/// Expands `#[derive(AData)]` for a struct into its impls, accessors, and descriptor.
fn expand_struct(
    input: &DeriveInput,
    container: &ContainerAttrs,
    generics: &Generics,
) -> SynResult<proc_macro2::TokenStream> {
    let fields = fields::named_fields(input, container)?;

    let name = &input.ident;
    let vis = &input.vis;
    let ref_name = format_ident!("Arbor{}", name);
    let mut_name = format_ident!("Arbor{}Mut", name);
    let desc_name = format_ident!("Arbor{}Desc", name);
    let field_names: Vec<String> = fields
        .iter()
        .filter(|field| field.is_stored_at_name())
        .map(|field| field.name().to_string())
        .collect();

    // Built once, for the constants that hold them and for the `store` and `load` that evaluate them.
    let mut checks = flatten::shadowing_checks(&fields);
    checks.extend(flatten::alias_checks(&fields));

    let adata = data::a_data_impl(name, &ref_name, &mut_name, &fields, generics, &checks);
    let accessors = accessors::accessors(vis, &ref_name, &mut_name, &fields, generics);
    let desc = desc::desc_struct(vis, &desc_name, &name.unraw().to_string(), &field_names);
    let flatten = flatten::flatten_impl(name, &fields, generics, &checks);
    let indexed = index::indexed_impl(name, &fields, container.indexes(), generics)?;

    Ok(quote::quote! {
        #adata
        #accessors
        #desc
        #flatten
        #indexed
    })
}
