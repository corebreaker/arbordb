//! The names that the derive takes from a definition, as it writes them in the code of its own.
//!
//! The compiler tells the code that a derive writes from the code of its user by the context of each span.
//! A name keeps that of the definition it comes from, whatever name the derive makes of it,
//! and is then linted as if the user had written it there: a deprecated type is reported as used by its own impls,
//! and the getter `type__mut` of a field `type_` as badly named.
//! So the derive gives each of these names the context of its expansion, as the derives of the standard library do:
//! a lint then reports nothing there.
//! No `#[allow(...)]` would do as much: where a crate forbids the lint, it fails to compile.
//!
//! The other tokens of the definition stay as they are, since that context carries the edition of the derive with it:
//! the type of a field means what it means in the edition of its crate.
//! What the definition allows on it is allowed on the code of the derive instead (`allowed_lints`).

use proc_macro2::{Ident, Span, TokenStream};
use quote::ToTokens;
use syn::Visibility;

use crate::{place::placed, tokens::map_idents};

/// `ident`, a name of the definition, as a name that the derive writes at the same place, where an error then points:
/// that of the type, one that the derive declares, of an accessor or of a getter,
/// or a field in an expression that stands there as a whole (`data::borrowed`).
pub(crate) fn derived(ident: &Ident) -> Ident {
    at(ident, placed(ident.span()))
}

/// `ident`, a field or a variant of the definition, as a name that an expression or a pattern of the derive uses,
/// at the place of the derive, where the rest of it stands: an error about the expression points there,
/// rather than at all that stands between the derive and the field.
pub(crate) fn used(ident: &Ident) -> Ident {
    at(ident, Span::call_site())
}

/// `vis`, the visibility of the type, as that of an item that the derive declares.
/// It opens the item, which takes its context: where a macro writes the definition, that of the macro would win over
/// that of the derive, and an accessor that nothing uses would be reported as dead code of the user's.
/// The path of a `pub(in path)` stays as it is, since it depends on the edition of its crate.
pub(crate) fn derived_vis(vis: &Visibility) -> Visibility {
    let mut vis = vis.clone();

    let token = match &mut vis {
        Visibility::Public(token) => token,
        Visibility::Restricted(restricted) => &mut restricted.pub_token,
        Visibility::Inherited => return vis,
    };

    token.span = placed(token.span);

    vis
}

/// `ident`, at `span`, one in the context of the expansion of the derive.
fn at(ident: &Ident, span: Span) -> Ident {
    // The edition of the derive reserves `gen`, which a definition of an earlier one may take for a name.
    if ident == "gen" {
        return Ident::new_raw("gen", span);
    }

    let mut name = ident.clone();
    name.set_span(span);

    name
}

/// `code`, that of a deprecated type, with each `name`, that of the type, as a name of the derive's own:
/// in its impls, and wherever the definition names the type itself, in the type of a field, in a bound
/// or in the path that an attribute gives.
/// The type is deprecated for its users, not for its definition.
///
/// A name does not tell what it resolves to: another type of that name, at another path, is taken for this one.
/// Where the definition itself names it, in the type of a field or in a bound, a deprecated one is still reported;
/// where an attribute alone does (`from = "v1::Config"`, on a deprecated `Config`), nothing reports it.
pub(crate) fn derived_everywhere(code: TokenStream, name: &Ident) -> TokenStream {
    map_idents(code, &|ident| {
        if ident == *name {
            derived(&ident).into_token_stream()
        } else {
            ident.into_token_stream()
        }
    })
}

#[cfg(test)]
mod tests {
    use quote::format_ident;

    use super::*;

    #[test]
    fn a_name_stays_the_same_but_one_that_the_edition_of_the_derive_reserves() {
        for name in [derived, used] {
            assert_eq!(name(&format_ident!("id")), "id");
            assert_eq!(name(&format_ident!("r#type")), "r#type");
            assert_eq!(name(&format_ident!("gen")), "r#gen");
            assert_eq!(name(&format_ident!("r#gen")), "r#gen");
        }
    }
}
