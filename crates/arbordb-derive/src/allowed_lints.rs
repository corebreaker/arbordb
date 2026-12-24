//! The lints that a definition allows, allowed on the code that the derive writes for it.
//!
//! That code holds what the definition holds: the types of its fields, its parameters, its bounds.
//! A lint that reports them there reports them in the code of the derive too, which an `#[allow(...)]`
//! on the definition does not reach: the impls and the accessors stand beside the type, not in it.
//! So each item that the derive writes takes the levels with which the definition silences a lint ([`AllowedLints`]),
//! as the derives of the standard library give their impls the levels of the type.
//!
//! The derive allows nothing by itself: an `#[allow(...)]` fails to compile in a crate that forbids the lint,
//! where the definition holds none.

use crate::parameters::attributes;

use proc_macro2::TokenStream;
use quote::quote;
use syn::{Attribute, Data, DeriveInput, Field, File, Meta, Result as SynResult};

/// The attributes that allow, on an item of the derive, what the definition allows.
pub(crate) struct AllowedLints {
    /// An `#[allow(...)]` per list of lints that the definition allows, each list once.
    attributes: Vec<TokenStream>,
}

impl AllowedLints {
    /// Reads the levels that `input` sets on the type, on its parameters, on its variants, and on their fields or its
    /// own. All of them apply to all of the code: the type of one field is in that of the whole type.
    pub(crate) fn of(input: &DeriveInput) -> Self {
        let mut allowed = Self {
            attributes: Vec::new(),
        };

        allowed.read(&input.attrs);

        for param in &input.generics.params {
            allowed.read(attributes(param));
        }

        match &input.data {
            Data::Struct(data) => allowed.read_fields(&data.fields),
            Data::Enum(data) => {
                for variant in &data.variants {
                    allowed.read(&variant.attrs);
                    allowed.read_fields(&variant.fields);
                }
            }
            Data::Union(data) => allowed.read_fields(&data.fields.named),
        }

        allowed
    }

    /// Reads the levels that `fields` set, those of a struct, of a variant or of a union.
    fn read_fields<'a>(&mut self, fields: impl IntoIterator<Item = &'a Field>) {
        for field in fields {
            self.read(&field.attrs);
        }
    }

    /// Reads the levels that silence a lint among `attrs`: `allow`, and `expect`, which the definition fulfills,
    /// and which the code of the derive then allows, since it may hold nothing to expect.
    /// A level that has a lint report something (`warn`, `deny`, `forbid`) is for the definition alone.
    fn read(&mut self, attrs: &[Attribute]) {
        for attr in attrs {
            let Meta::List(list) = &attr.meta else {
                continue;
            };

            if !list.path.is_ident("allow") && !list.path.is_ident("expect") {
                continue;
            }

            let lints = &list.tokens;
            let attribute = quote! { #[allow(#lints)] };
            let written = attribute.to_string();

            // Several fields often allow the same lints.
            if !self.attributes.iter().any(|read| read.to_string() == written) {
                self.attributes.push(attribute);
            }
        }
    }

    /// `code`, the items that the derive writes, each under the attributes that allow what the definition allows.
    pub(crate) fn on_each_item(&self, code: TokenStream) -> SynResult<TokenStream> {
        if self.attributes.is_empty() {
            return Ok(code);
        }

        let attributes: TokenStream = self.attributes.iter().cloned().collect();
        let items = syn::parse2::<File>(code)?.items;

        Ok(quote! {
            #(
                #attributes
                #items
            )*
        })
    }
}
