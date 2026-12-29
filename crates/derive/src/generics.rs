//! Propagation of a type's generics and bounds onto the generated `AData` impl
//! and accessor types.

use proc_macro2::{Ident, TokenStream};
use quote::quote;
use syn::{ext::IdentExt, parse_quote_spanned, punctuated::Punctuated, GenericParam, Token, Type, WherePredicate};

use crate::field_type::FieldType;

/// A parsed `bound = "..."` predicate list (e.g. `T: AData, U: Clone`).
pub(crate) type Bounds = Punctuated<WherePredicate, Token![,]>;

/// Pre-rendered generics fragments for the code generators. Built once per type
/// by [`Generics::analyze`]; for a non-generic type every fragment is empty (bar
/// the accessors' `'__t`), so the generated code is unchanged.
pub(crate) struct Generics {
    /// The impl generics for the `AData` impl on the original type (`<T>`).
    a_data_impl:    TokenStream,
    /// The type generics for the original type (`<T>`).
    a_data_ty:      TokenStream,
    /// The where-clause for the `AData` impl (`where T: AData`, or the custom bound).
    a_data_where:   TokenStream,
    /// The accessor impl generics, including the extra `'__t` (`<'__t, T>`).
    accessor_impl:  TokenStream,
    /// The accessor type generics (`<'__t, T>`).
    accessor_ty:    TokenStream,
    /// The accessor where-clause (identical to the `AData` one).
    accessor_where: TokenStream,
    /// A trailing `__marker: PhantomData<…>,` field (empty without lifetime or type params).
    phantom_field:  TokenStream,
    /// The matching `__marker: PhantomData,` initializer (empty without lifetime or type params).
    phantom_init:   TokenStream,
    /// The original type's generics with the `AData` bounds, kept to extend their where-clause.
    a_data:         syn::Generics,
}

impl Generics {
    /// Builds the fragments from a type's declared generics, applying either the
    /// custom `bound` predicates (which replace the synthesized bounds) or the
    /// default `T: AData` on every type parameter.
    ///
    /// The parameters lose their attributes, which are for the definition alone: the helper attribute of another derive
    /// means nothing on an impl. Those that allow a lint are allowed on all of the code (`allowed_lints`).
    pub(crate) fn analyze(generics: &syn::Generics, bound: Option<&Bounds>) -> Self {
        let mut adata = generics.clone();

        for param in &mut adata.params {
            match param {
                GenericParam::Lifetime(param) => param.attrs.clear(),
                GenericParam::Type(param) => param.attrs.clear(),
                GenericParam::Const(param) => param.attrs.clear(),
            }
        }

        {
            let where_clause = adata.make_where_clause();

            match bound {
                Some(predicates) => where_clause.predicates.extend(predicates.iter().cloned()),
                None => {
                    for param in &generics.params {
                        if let GenericParam::Type(type_param) = param {
                            let ident = &type_param.ident;

                            where_clause
                                .predicates
                                .push(syn::parse_quote! { #ident: ::arbordb::data::AData });
                        }
                    }
                }
            }
        }

        // Accessors carry an extra `'__t` for the borrowed reader/writer.
        // Named as the derive's type parameters are (`__W`), it leaves any other name to the definition,
        // which may declare a `'t`, or bind one (`for<'t>`), and to a macro in it, whose names the derive never sees.
        let mut accessor = adata.clone();
        accessor.params.insert(0, syn::parse_quote!('__t));

        let (adata_impl, _, adata_where) = adata.split_for_impl();
        let (accessor_impl, _, accessor_where) = accessor.split_for_impl();
        let (adata_ty, accessor_ty) = (arguments(&adata), arguments(&accessor));

        // Lifetime and type parameters appear only in the accessors' getter return types, never
        // their fields, so a `PhantomData` keeps each one "used" (avoids E0392).
        // Each type has one of its own there, since several may be `?Sized`, and a tuple holds one such type at most.
        let lifetimes: Vec<&syn::Lifetime> = generics.lifetimes().map(|param| &param.lifetime).collect();
        let type_params: Vec<&syn::Ident> = generics.type_params().map(|param| &param.ident).collect();
        let (phantom_field, phantom_init) = if lifetimes.is_empty() && type_params.is_empty() {
            (quote! {}, quote! {})
        } else {
            (
                quote! {
                    __marker: ::core::marker::PhantomData<
                        fn() -> ( #(&#lifetimes (),)* #(::core::marker::PhantomData<#type_params>,)* )
                    >,
                },
                quote! { __marker: ::core::marker::PhantomData, },
            )
        };

        Self {
            a_data_impl: quote! { #adata_impl },
            a_data_ty: adata_ty,
            a_data_where: quote! { #adata_where },
            accessor_impl: quote! { #accessor_impl },
            accessor_ty,
            accessor_where: quote! { #accessor_where },
            phantom_field,
            phantom_init,
            a_data: adata,
        }
    }

    /// The where-clause for the impls of a type whose `#[arbor(flatten)]` fields have the types `flattened`:
    /// [`adata_where`](Self::adata_where)'s predicates, and `AFlatten` on each of those types that is a type parameter,
    /// so that the impls hold for the parameters that merge alone.
    ///
    /// It asks nothing about the other types, which the impls require to be `AFlatten` in their bodies
    /// (`flatten::merge_checked`, `AFlatten::NAMES`), from what the bounds of the type say.
    /// One may hold values of the type that flattens it, as the `History<Doc>` that a `Doc` flattens does,
    /// and so ask for these very impls: a where-clause that asked about it would ask for itself, without end (E0275).
    /// One that asks about the parameters alone never does, whatever leads back to the type:
    /// it goes down into the arguments of the type, each of which is smaller than the type.
    ///
    /// An alias of a parameter, or a macro that writes one, is one of those other types:
    /// the derive cannot tell what it stands for, so the bounds of the type must say that the parameter is `AFlatten`.
    pub(crate) fn adata_where_flattening<'a>(
        &self,
        flattened: impl IntoIterator<Item = &'a FieldType<'a>>,
    ) -> TokenStream {
        let mut generics = self.a_data.clone();
        let where_clause = generics.make_where_clause();

        for ty in flattened.into_iter().filter(|ty| self.is_type_param(ty.syntax())) {
            where_clause
                .predicates
                .push(parse_quote_spanned! { ty.end() => #ty: ::arbordb::data::AFlatten });
        }

        let (_, _, where_clause) = generics.split_for_impl();

        quote! { #where_clause }
    }

    /// Whether `ty`, the type of a field, is a type parameter, written raw or not (`r#T`), in parentheses or not,
    /// or in the group that a macro makes of a type it captured (`$ty:ty`).
    fn is_type_param(&self, ty: &Type) -> bool {
        match ty {
            Type::Group(group) => self.is_type_param(&group.elem),
            Type::Paren(paren) => self.is_type_param(&paren.elem),
            Type::Path(path) => {
                let name = path.path.get_ident().map(Ident::unraw);

                self.a_data.type_params().any(|param| name == Some(param.ident.unraw()))
            }
            _ => false,
        }
    }

    /// Whether the type declares generic parameters: a lifetime, a type or a constant.
    /// A constant that names the type cannot be written outside its impls then, so that it is evaluated there,
    /// once the parameters are known.
    pub(crate) fn is_generic(&self) -> bool {
        !self.a_data.params.is_empty()
    }

    /// Whether the type declares a type parameter, which the derive bounds by itself unless `bound` does.
    pub(crate) fn has_type_param(&self) -> bool {
        self.a_data.type_params().next().is_some()
    }

    /// The impl generics for the `AData` impl on the original type (`<T>`).
    pub(crate) fn adata_impl(&self) -> &TokenStream {
        &self.a_data_impl
    }

    /// The type generics for the original type (`<T>`).
    pub(crate) fn adata_ty(&self) -> &TokenStream {
        &self.a_data_ty
    }

    /// The where-clause for the `AData` impl (`where T: AData`, or the custom bound).
    pub(crate) fn adata_where(&self) -> &TokenStream {
        &self.a_data_where
    }

    /// The accessor impl generics, including the extra `'__t` (`<'__t, T>`).
    pub(crate) fn accessor_impl(&self) -> &TokenStream {
        &self.accessor_impl
    }

    /// The accessor type generics (`<'__t, T>`), used at the GAT reference and impl target.
    pub(crate) fn accessor_ty(&self) -> &TokenStream {
        &self.accessor_ty
    }

    /// The accessor where-clause (identical to the `AData` one).
    pub(crate) fn accessor_where(&self) -> &TokenStream {
        &self.accessor_where
    }

    /// A trailing `__marker: PhantomData<…>,` field (empty without lifetime or type params).
    pub(crate) fn phantom_field(&self) -> &TokenStream {
        &self.phantom_field
    }

    /// The matching `__marker: PhantomData,` initializer (empty without lifetime or type params).
    pub(crate) fn phantom_init(&self) -> &TokenStream {
        &self.phantom_init
    }
}

/// The arguments that give the parameters of `generics` to the type that declares them (`<'a, T, { N }>`),
/// or nothing for a type that declares none.
/// A constant stands in a block, where a name is that of a value:
/// on its own, the compiler would take it for that of a type of its module, if one has it.
pub(crate) fn arguments(generics: &syn::Generics) -> TokenStream {
    if generics.params.is_empty() {
        return quote! {};
    }

    // Between the brackets of the definition, so that an error about the type underlines it there.
    let (open, close) = (
        generics.lt_token.unwrap_or_default(),
        generics.gt_token.unwrap_or_default(),
    );
    let arguments = generics.params.iter().map(|param| match param {
        GenericParam::Lifetime(param) => {
            let lifetime = &param.lifetime;

            quote! { #lifetime }
        }
        GenericParam::Type(param) => {
            let ident = &param.ident;

            quote! { #ident }
        }
        GenericParam::Const(param) => {
            let ident = &param.ident;

            quote! { { #ident } }
        }
    });

    quote! { #open #(#arguments),* #close }
}

#[cfg(test)]
mod tests {
    use syn::parse_quote;

    use super::*;

    #[test]
    fn the_impls_leave_the_attributes_of_a_parameter_to_the_definition() {
        // Those of another derive, which means nothing out of the definition that it reads.
        let declared = parse_quote! { <#[of_another] 'a, #[of_another] T, #[of_another] const N: usize> };
        let generics = Generics::analyze(&declared, None);

        assert_eq!(generics.adata_impl().to_string(), "< 'a , T , const N : usize >");
        assert_eq!(
            generics.accessor_impl().to_string(),
            "< '__t , 'a , T , const N : usize >"
        );
        assert_eq!(generics.adata_ty().to_string(), "< 'a , T , { N } >");
        assert_eq!(generics.accessor_ty().to_string(), "< '__t , 'a , T , { N } >");
    }
}
