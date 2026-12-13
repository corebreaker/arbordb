//! One element of a tuple variant, with its `#[arbor(...)]` attributes parsed, and the code that stores and loads it.
//!
//! An element is stored at its position among the elements that the variant stores, rather than at a name:
//! `skip` and `skip_store` leave it out, and the elements after it take its position, as Serde does.
//! So it takes no attribute that names a field (`rename`, `alias`, `flatten`),
//! and `skip_store_if` only on the last element that the variant stores, whose omission shifts no other.

use super::{repr::EnumRepr, variant::binding};
use crate::attr::FieldAttrs;
use proc_macro2::TokenStream;
use quote::quote;
use syn::{Error, FieldsUnnamed, Ident, Result as SynResult, Type};

/// One element of a tuple variant, with its `#[arbor(...)]` attributes parsed.
pub(super) struct Element<'a> {
    /// The element's index in the variant's declaration, which names its binding.
    index:    usize,
    /// The element type.
    ty:       &'a Type,
    /// The element's parsed `#[arbor(...)]` attributes: the skip family, its default, a custom store or load.
    attrs:    FieldAttrs,
    /// The element's position among those that the variant stores, or `None` for one it never stores.
    position: Option<usize>,
}

impl<'a> Element<'a> {
    /// The element type.
    pub(super) fn ty(&self) -> &'a Type {
        self.ty
    }

    /// The element's parsed `#[arbor(...)]` attributes.
    pub(super) fn attrs(&self) -> &FieldAttrs {
        &self.attrs
    }

    /// The element's position among those that the variant stores, or `None` for one it never stores.
    pub(super) fn position(&self) -> Option<usize> {
        self.position
    }

    /// The name that binds the element's value in the generated code.
    pub(super) fn binding(&self) -> Ident {
        binding(self.index)
    }

    /// The pattern of the element in the pattern of its variant: its binding, or `_` for one never stored.
    pub(super) fn pattern(&self) -> TokenStream {
        match self.position {
            Some(_) => {
                let bind = self.binding();

                quote! { #bind }
            }
            None => quote! { _ },
        }
    }

    /// The statements that store the element, at its position in the payload at `__payload`
    /// ([`EnumRepr::element_path`]), `newtype` for the single element of a newtype variant.
    /// `skip_store_if` makes the write conditional, and `store_with` / `with` replace the type's `AData::store`.
    /// Nothing for an element that the variant never stores.
    pub(super) fn store(&self, repr: &EnumRepr, newtype: bool) -> TokenStream {
        let Some(position) = self.position else {
            return quote! {};
        };

        let bind = self.binding();
        let path = repr.element_path(newtype, position);

        let store = match self.attrs.store_fn() {
            Some(store_fn) => quote! {
                #store_fn(#bind, writer, #path)?;
            },
            None => quote! {
                ::arbordb::data::AData::store(#bind, writer, #path)?;
            },
        };

        match self.attrs.skip_store_if() {
            Some(predicate) => quote! {
                if !#predicate(#bind) {
                    #store
                }
            },
            None => store,
        }
    }

    /// The expression of the element's value, loaded from its position in the payload at `__payload`
    /// ([`EnumRepr::element_path`]), `newtype` for the single element of a newtype variant,
    /// which returns on an error with `?`: the default of an element never loaded (`skip`, `skip_store`, `skip_load`),
    /// else the element at its position, or its default, if it has one, when none is there.
    /// `load_with` / `with` replace the type's `AData::load`.
    pub(super) fn load(&self, repr: &EnumRepr, newtype: bool) -> TokenStream {
        let Some(position) = self.position.filter(|_| self.attrs.loads_from_node()) else {
            return self.attrs.default_expr();
        };

        let ty = self.ty;
        let path = repr.element_path(newtype, position);

        let load = match self.attrs.load_fn() {
            Some(load_fn) => quote! { #load_fn(reader, #path)? },
            None => quote! { <#ty as ::arbordb::data::AData>::load(reader, #path)? },
        };

        if self.attrs.field_default().is_none() {
            return load;
        }

        let default = self.attrs.default_expr();

        quote! {
            if ::arbordb::access::Reader::exists_at(reader, #path)? {
                #load
            } else {
                #default
            }
        }
    }
}

/// Parses the elements of a tuple variant: each takes its position among those the variant stores,
/// and none takes an attribute that names a field, nor `skip_store_if` where it would shift another element.
pub(super) fn elements(unnamed: &FieldsUnnamed) -> SynResult<Vec<Element<'_>>> {
    let mut elements = Vec::with_capacity(unnamed.unnamed.len());
    let mut stored = 0;

    for (index, field) in unnamed.unnamed.iter().enumerate() {
        let attrs = FieldAttrs::parse(&field.attrs, "element")?;
        attrs.check_positional()?;

        let position = if attrs.in_shape() {
            stored += 1;

            Some(stored - 1)
        } else {
            None
        };

        elements.push(Element {
            index,
            ty: &field.ty,
            attrs,
            position,
        });
    }

    left_out(&elements)?;

    Ok(elements)
}

/// Rejects, under internal tagging, an element of the variant `variant` stored at the name of the tag `tag`:
/// an element is stored at the key named after its position, in the object that holds the tag,
/// so it would replace the tag.
pub(super) fn beside_tag(elements: &[Element], variant: &Ident, tag: &str) -> SynResult<()> {
    let clash = elements
        .iter()
        .find(|element| element.position.is_some_and(|position| position.to_string() == tag));

    if let Some(element) = clash {
        // no-coverage:start — attribute-validation error (invalid input never compiles)
        return Err(Error::new(
            variant.span(),
            format!(
                "element {} of variant `{variant}` is stored at the name of the tag \"{tag}\", which it would replace",
                element.index,
            ),
        ));
        // no-coverage:stop
    }

    Ok(())
}

/// Rejects `skip_store_if` on an element that the variant stores, where leaving it out would shift another element
/// or leave the variant without the payload that its load reads:
/// on the element of a newtype variant, which is the payload itself,
/// or on an element of a tuple variant that stores another one after it, which would take its position.
/// A `default` on the last element fills it back in, as on a field.
fn left_out(elements: &[Element]) -> SynResult<()> {
    for (index, element) in elements.iter().enumerate() {
        if let Some(predicate) = element.attrs.skip_store_if()
            && element.position.is_some()
        {
            if elements.len() == 1 {
                // no-coverage:start — attribute-validation error (invalid input never compiles)
                return Err(Error::new_spanned(
                    predicate,
                    "`skip_store_if` does not apply to the element of a newtype variant, \
                     which is stored as the variant's payload",
                ));
                // no-coverage:stop
            }

            if elements[index + 1..].iter().any(|later| later.position.is_some()) {
                // no-coverage:start — attribute-validation error (invalid input never compiles)
                return Err(Error::new_spanned(
                    predicate,
                    "`skip_store_if` applies only to the last element that a tuple variant stores: \
                     the elements after this one would take its position when it is left out",
                ));
                // no-coverage:stop
            }
        }
    }

    Ok(())
}
