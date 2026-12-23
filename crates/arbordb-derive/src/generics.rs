//! Propagation of a type's generics and bounds onto the generated `AData` impl
//! and accessor types.

use proc_macro2::{Span, TokenStream};
use quote::{quote, ToTokens};
use syn::{spanned::Spanned, parse_quote_spanned, GenericParam, Token, Type, WherePredicate, punctuated::Punctuated};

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
    pub(crate) fn analyze(generics: &syn::Generics, bound: Option<&Bounds>) -> Self {
        let mut adata = generics.clone();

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

        let (adata_impl, adata_ty, adata_where) = adata.split_for_impl();
        let (accessor_impl, accessor_ty, accessor_where) = accessor.split_for_impl();

        // Lifetime and type parameters appear only in the accessors' getter return types, never
        // their fields, so a `PhantomData` keeps each one "used" (avoids E0392).
        let lifetimes: Vec<&syn::Lifetime> = generics.lifetimes().map(|param| &param.lifetime).collect();
        let type_params: Vec<&syn::Ident> = generics.type_params().map(|param| &param.ident).collect();
        let (phantom_field, phantom_init) = if lifetimes.is_empty() && type_params.is_empty() {
            (quote! {}, quote! {})
        } else {
            (
                quote! {
                    __marker: ::core::marker::PhantomData<fn() -> ( #(&#lifetimes (),)* #(#type_params,)* )>,
                },
                quote! { __marker: ::core::marker::PhantomData, },
            )
        };

        Self {
            a_data_impl: quote! { #adata_impl },
            a_data_ty: quote! { #adata_ty },
            a_data_where: quote! { #adata_where },
            accessor_impl: quote! { #accessor_impl },
            accessor_ty: quote! { #accessor_ty },
            accessor_where: quote! { #accessor_where },
            phantom_field,
            phantom_init,
            a_data: adata,
        }
    }

    /// The where-clause for the `AData` impl of a struct whose `#[arbor(flatten)]` fields have the types `flattened`:
    /// [`adata_where`](Self::adata_where)'s predicates, and `AFlatten` on each of those types.
    /// A field whose type is not stored as an object thus fails to compile, with an error pointing at that type;
    /// one whose type involves a type parameter makes the impl require it of that parameter.
    pub(crate) fn adata_where_flattening<'a>(&self, flattened: impl IntoIterator<Item = &'a Type>) -> TokenStream {
        let mut generics = self.a_data.clone();
        let where_clause = generics.make_where_clause();

        for ty in flattened {
            let last = end_span(ty);

            where_clause
                .predicates
                .push(parse_quote_spanned! { last => #ty: ::arbordb::data::AFlatten });
        }

        let (_, _, where_clause) = generics.split_for_impl();

        quote! { #where_clause }
    }

    /// Whether the type declares generic parameters: a lifetime, a type or a constant.
    /// A constant that names the type cannot be written outside its impls then, so that it is evaluated there,
    /// once the parameters are known.
    pub(crate) fn is_generic(&self) -> bool {
        !self.a_data.params.is_empty()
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

/// The span of the last token of `ty`, which a bound or a path that names `ty` takes,
/// so that an error about the type underlines the whole type, as the same error from either does.
pub(crate) fn end_span(ty: &Type) -> Span {
    ty.to_token_stream()
        .into_iter()
        .last()
        .map_or_else(|| ty.span(), |token| token.span())
}
