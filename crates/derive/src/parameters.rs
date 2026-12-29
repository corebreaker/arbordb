//! [`refusals`]: the generic parameters that the derive refuses, since its code could not name what they hide.

use syn::{Attribute, DeriveInput, Error, GenericParam};

use crate::companions::Companions;

/// The refusals of the parameters of `input`, each pointing at what it refuses:
///
/// - an `#[arbor(...)]` on one, which would do nothing: the type neither stores a parameter nor loads it;
/// - a type parameter that has the name of the type, or that of an accessor that the derive declares beside it, unless
///   the type `delegates` to another one, whose accessors are its own: the impls declare the parameter, which there
///   stands for that name in place of the type.
///
/// A constant never hides a type: it is a value, which the impls name in a block (`generics::arguments`).
/// Nor does the descriptor, which has no parameter, stand in the scope of one.
pub(crate) fn refusals(input: &DeriveInput, delegates: bool) -> Vec<Error> {
    let name = &input.ident;
    let companions = Companions::of(name);
    let attrs = input.generics.params.iter().flat_map(attributes);
    let mut refusals = Vec::new();

    for attr in attrs.filter(|attr| attr.path().is_ident("arbor")) {
        // no-coverage:start — attribute-validation error (invalid input never compiles)
        refusals.push(Error::new_spanned(
            attr,
            "`#[arbor(...)]` does not apply to a parameter, which the type neither stores nor loads: \
             a `bound` on the type bounds it",
        ));
        // no-coverage:stop
    }

    // What the impls name beside the parameters that they declare.
    let mut named = vec![(name, "the type itself")];

    if !delegates {
        named.push((companions.ref_name(), "the read accessor of the type"));
        named.push((companions.mut_name(), "the write accessor of the type"));
    }

    for param in input.generics.type_params() {
        let Some((_, hidden)) = named.iter().find(|(named, _)| param.ident == **named) else {
            continue;
        };

        // no-coverage:start — attribute-validation error (invalid input never compiles)
        refusals.push(Error::new(
            param.ident.span(),
            format!(
                "parameter `{param}` has the name of {hidden}, which the impls of `{name}` could then not name",
                param = param.ident,
            ),
        ));
        // no-coverage:stop
    }

    refusals
}

/// The attributes of `param`.
pub(crate) fn attributes(param: &GenericParam) -> &[Attribute] {
    match param {
        GenericParam::Lifetime(param) => &param.attrs,
        GenericParam::Type(param) => &param.attrs,
        GenericParam::Const(param) => &param.attrs,
    }
}
