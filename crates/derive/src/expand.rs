//! Top-level `#[derive(AData)]` expansion: dispatch on the input's shape and
//! assemble a struct's `AData` impl, accessors, descriptor, `AFlatten` and `AIndexed` impls.
//! Enums are handed off to [`enums`]; delegated conversions to [`convert`].

use syn::{ext::IdentExt, Data, DeriveInput, Result as SynResult};

use crate::{
    allowed_lints::AllowedLints,
    attr::{
        table::{unused_on_type, TypeShape},
        ContainerAttrs,
    },
    companions::Companions,
    derived_name::{derived_everywhere, derived_vis},
    generics::Generics,
    packed::is_packed,
    self_type::name_self,
    accessors,
    convert,
    data,
    desc,
    enums,
    fields,
    flatten,
    index,
    parameters,
    refusal,
};

/// Expands the input into code that the compiler and clippy do not report in the crate of its user,
/// since the user did not write it: they report the definition itself, where it breaks a lint that it does not allow.
/// The code names the type, which may be deprecated ([`derived_everywhere`]),
/// and holds what the definition holds, on which the definition may allow a lint ([`AllowedLints`]).
pub(super) fn expand(input: DeriveInput) -> SynResult<proc_macro2::TokenStream> {
    let name = input.ident.clone();
    let deprecated = input.attrs.iter().any(|attr| attr.path().is_ident("deprecated"));
    let allowed = AllowedLints::of(&input);

    let mut code = expand_shape(input)?;

    if deprecated {
        code = derived_everywhere(code, &name);
    }

    allowed.on_each_item(code)
}

/// Dispatches on the input.
/// A type stored as another one (`from` / `into` / `try_from`) goes to the delegated conversion, whatever its shape;
/// any other goes to the expansion of a struct or of an enum, and a union is rejected.
/// Generics are supported via [`Generics`].
/// Each of them reads a definition where the name of the type stands for each `Self` ([`name_self`]),
/// so that it may copy the type of a field, or a bound, out of the impls of the type.
fn expand_shape(mut input: DeriveInput) -> SynResult<proc_macro2::TokenStream> {
    let mut container = ContainerAttrs::parse(&input.attrs)?;
    let parameters = refusal::all(parameters::refusals(&input, container.delegates()));
    name_self(&mut input, container.bound_mut());

    let generics = Generics::analyze(&input.generics, container.bound());

    let code = match &input.data {
        // `from`/`into`/`try_from` store the value AS a target type, bypassing shredding.
        _ if container.delegates() => convert::convert_impl(&input, &container, &generics),
        Data::Struct(_) => expand_struct(&input, &container, &generics),
        Data::Enum(data) => enums::expand_enum(&input, data, &container, &generics),
        // no-coverage:start — a union never reaches the value model (invalid input never compiles)
        Data::Union(_) => Err(syn::Error::new_spanned(
            &input.ident,
            "#[derive(AData)] does not support unions",
        )),
        // no-coverage:stop
    };

    let ((), code) = refusal::both(parameters, code)?;

    Ok(code)
}

/// Expands `#[derive(AData)]` for a struct into its impls, accessors, and descriptor.
/// A positional one has no `AFlatten` impl: its list has no name at which its fields would stand in another object.
fn expand_struct(
    input: &DeriveInput,
    container: &ContainerAttrs,
    generics: &Generics,
) -> SynResult<proc_macro2::TokenStream> {
    let positional = container.positional();
    let shape = if positional {
        TypeShape::Positional
    } else {
        TypeShape::Struct
    };

    let unused = refusal::all(unused_on_type(container, shape, generics));
    let ((), fields) = refusal::both(unused, fields::named_fields(input, container))?;

    let name = &input.ident;
    let vis = &derived_vis(&input.vis);
    let type_name = name.unraw().to_string();
    let companions = Companions::of(name);
    let field_names: Vec<String> = fields
        .iter()
        .filter(|field| field.has_own_vnode())
        .map(|field| field.name().to_string())
        .collect();

    // Built once, for the constants that hold them and for the `store` and `load` that evaluate them.
    let mut checks = flatten::shadowing_checks(&fields);
    checks.extend(flatten::alias_checks(&fields));

    let packed = is_packed(&input.attrs);
    let adata = data::a_data_impl(name, &companions, &fields, positional, packed, generics, &checks);
    let accessors = accessors::accessors(&type_name, vis, &companions, &fields, generics);
    let desc = desc::desc_struct(vis, companions.desc_name(), &type_name, &field_names, positional);
    let flatten = (!positional).then(|| flatten::flatten_impl(name, &fields, packed, generics, &checks));
    let indexed = index::indexed_impl(name, &fields, container.indexes(), generics)?;

    Ok(quote::quote! {
        #adata
        #accessors
        #desc
        #flatten
        #indexed
    })
}
