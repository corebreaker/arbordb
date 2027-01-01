//! A resolved enum variant: its AST vnode paired with the `#[arbor(...)]` naming
//! (stored tag, load-only aliases, and the `other` catch-all flag),
//! and its payload, with the attributes of its elements or fields parsed.

use proc_macro2::TokenStream;
use quote::{format_ident, quote};
use syn::{Ident, LitStr, Variant};

use super::{element::Element, repr::EnumRepr, shape::Shape};
use crate::{
    derived_name::used,
    field_type::FieldType,
    fields::Field,
    flatten::{alias_checks, flattened_types, shadowing_checks, tag_checks},
};

/// One variant with its `#[arbor(...)]` naming resolved.
pub(super) struct VariantInfo<'a> {
    /// The variant AST vnode (identifier + fields).
    variant: &'a Variant,
    /// The stored tag (primary name written on store):
    /// the variant's `rename`, else `rename_all` applied to its identifier, a raw one without its `r#`.
    tag:     String,
    /// Extra tags accepted on load, in declaration order, as written, so that a refusal points at one.
    aliases: Vec<LitStr>,
    /// Whether this is the `#[arbor(other)]` catch-all variant.
    other:   bool,
    /// The variant's payload, with the `#[arbor(...)]` attributes of its elements or fields parsed.
    shape:   Shape<'a>,
}

impl<'a> VariantInfo<'a> {
    /// Pairs a variant's AST vnode with its resolved `#[arbor(...)]` naming and its payload.
    pub(super) fn new(variant: &'a Variant, tag: String, aliases: Vec<LitStr>, other: bool, shape: Shape<'a>) -> Self {
        Self {
            variant,
            tag,
            aliases,
            other,
            shape,
        }
    }

    /// The stored tag (primary name written on store):
    /// the variant's `rename`, else `rename_all` applied to its identifier, a raw one without its `r#`.
    pub(super) fn tag(&self) -> &str {
        &self.tag
    }

    /// The variant's payload: none, its elements, or its fields.
    pub(super) fn shape(&self) -> &Shape<'a> {
        &self.shape
    }

    /// Extra tags accepted on load, in declaration order, as written.
    pub(super) fn aliases(&self) -> &[LitStr] {
        &self.aliases
    }

    /// The variant identifier, as the definition writes it: a refusal names it, and points at it.
    pub(super) fn ident(&self) -> &Ident {
        &self.variant.ident
    }

    /// The variant identifier, as an expression or a pattern of the derive uses it ([`used`]).
    pub(super) fn used_ident(&self) -> Ident {
        used(&self.variant.ident)
    }

    /// The pattern of the variant, which binds each element or field that it stores ([`binding`]), and no other.
    pub(super) fn pattern(&self) -> TokenStream {
        let id = self.used_ident();

        match &self.shape {
            Shape::Unit => quote! { Self::#id },
            Shape::Tuple(elements) => {
                let patterns = elements.iter().map(Element::pattern);

                quote! { Self::#id(#(#patterns),*) }
            }
            Shape::Named(fields) => {
                let patterns = fields
                    .iter()
                    .enumerate()
                    .filter(|(_, field)| field.attrs().in_shape())
                    .map(|(index, field)| {
                        let ident = field.used_ident();
                        let bind = binding(index);

                        quote! { #ident: #bind }
                    });

                quote! { Self::#id { #(#patterns,)* .. } }
            }
        }
    }

    /// Whether this is the `#[arbor(other)]` catch-all variant.
    pub(super) fn other(&self) -> bool {
        self.other
    }

    /// Whether the variant holds an element or a field that only a `Writer` takes
    /// ([`FieldAttrs::needs_writer`](crate::attr::FieldAttrs::needs_writer)): its bytes then come from its `store`
    /// (`encode`).
    pub(super) fn needs_writer(&self) -> bool {
        match &self.shape {
            Shape::Unit => false,
            Shape::Tuple(elements) => elements.iter().any(|element| element.attrs().needs_writer()),
            Shape::Named(fields) => fields.iter().any(|field| field.attrs().needs_writer()),
        }
    }

    /// The element that the variant stores as its payload, if it is a newtype variant that stores its element:
    /// an untagged enum stores it bare, at its own vnode.
    /// None for any other variant, which an untagged enum stores as a `Null` leaf,
    /// a unit variant and a newtype variant whose element it never stores, stored as a unit variant is,
    /// or as a list or an object, a tuple variant of another length and a struct variant.
    pub(super) fn bare_element(&self) -> Option<&Element<'a>> {
        let Shape::Tuple(elements) = &self.shape else {
            return None;
        };

        let [element] = elements.as_slice() else {
            return None;
        };

        element.position().map(|_| element)
    }

    /// The types of the variant's flattened fields, each of which the enum's impls require to be `AFlatten`.
    pub(super) fn flattened_types(&self) -> impl Iterator<Item = &FieldType<'_>> {
        let fields: &[Field] = match &self.shape {
            Shape::Named(fields) => fields,
            Shape::Unit | Shape::Tuple(_) => &[],
        };

        flattened_types(fields)
    }

    /// The assertions that refuse two fields of a struct variant stored at one name in the object of its payload,
    /// one of them held by a struct that a flattened field holds (`flatten::shadowing_checks`),
    /// under internal tagging, a field of such a struct stored at the name of the tag, or with that alias
    /// (`flatten::tag_checks`), and a field with an alias at the name of another, one of them held by such a struct
    /// (`flatten::alias_checks`).
    /// None for a variant with no flattened field: the names and aliases of its own fields are checked at once.
    pub(super) fn checks(&self, repr: &EnumRepr) -> Vec<TokenStream> {
        let Shape::Named(fields) = &self.shape else {
            return Vec::new();
        };

        let mut checks = shadowing_checks(fields);

        if let EnumRepr::Internal {
            tag,
        } = repr
        {
            checks.extend(tag_checks(fields, self.ident(), tag));
        }

        checks.extend(alias_checks(fields));

        checks
    }
}

/// The name that binds, in the generated code, the value of the element or field of a variant declared at `index`:
/// a name of its own, which shadows neither a name of the generated code (`__writer`, `__at`, ...) nor a user's path.
pub(super) fn binding(index: usize) -> Ident {
    format_ident!("__field{index}")
}
