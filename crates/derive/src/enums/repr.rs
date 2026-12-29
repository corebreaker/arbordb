//! The enum representation (serde-style tagging) and its per-repr codegen helpers.
//!
//! `External` (the default) keys the payload under the variant tag; `Internal`
//! stores the tag in a named field alongside a flattened payload; `Adjacent`
//! stores the tag and the payload in two named fields; `Untagged` stores the
//! payload bare and, on load, tries each variant in declaration order.

use proc_macro2::TokenStream;
use quote::quote;
use syn::{Error, Ident, LitStr};

use super::tagging::Tagging;
use crate::{
    attr::ContainerAttrs,
    vpath::{child_index, child_name},
    path_name,
};

/// How an enum maps onto the tree; `External` is the default.
pub(super) enum EnumRepr {
    /// `{ Variant: payload }` — the object's single key is the tag.
    External,
    /// `{ <tag>: "Variant", <content>: payload }` — tag and payload in named fields.
    Adjacent {
        /// The field name holding the variant tag.
        tag:     String,
        /// The field name holding the payload.
        content: String,
    },
    /// `{ <tag>: "Variant", ..payload }` — tag and flattened payload in one object;
    /// tuple/newtype elements are keyed by their decimal index (`"0"`, `"1"`, …).
    Internal {
        /// The field name holding the variant tag.
        tag: String,
    },
    /// Bare payload, no tag; on load each variant is tried in declaration order.
    Untagged,
}

impl EnumRepr {
    /// The representation that the container attributes select.
    /// The table of attributes refuses those that it leaves out (`attr::table`):
    /// a `tag` or a `content` beside `untagged`, and a `content` without a `tag`.
    pub(super) fn from_container(container: &ContainerAttrs) -> Self {
        if container.untagged() {
            return Self::Untagged;
        }

        let Some(tag) = container.tag().map(LitStr::value) else {
            return Self::External;
        };

        match container.content().map(LitStr::value) {
            Some(content) => Self::Adjacent {
                tag,
                content,
            },
            None => Self::Internal {
                tag,
            },
        }
    }

    /// How the enum tells which of its variants a value holds, which the table of attributes judges them by.
    pub(super) fn tagging(&self) -> Tagging {
        match self {
            Self::External => Tagging::External,
            Self::Adjacent {
                ..
            } => Tagging::Adjacent,
            Self::Internal {
                ..
            } => Tagging::Internal,
            Self::Untagged => Tagging::Untagged,
        }
    }

    /// The refusals of the names at which the enum `name` stores its tag and the payload of its variants,
    /// the `tag` and the `content` of `container`:
    /// one that a path cannot carry as one name, pointing at it (see [`path_name`]),
    /// and a `content` named like the `tag`, which shares its object.
    pub(super) fn names_refused(&self, container: &ContainerAttrs, name: &Ident) -> Vec<Error> {
        if self.is_external() || self.is_untagged() {
            return Vec::new();
        }

        let names = [
            (container.tag(), "the tag is stored at"),
            (container.content(), "the content is stored at"),
        ];
        let mut refusals: Vec<Error> = names
            .into_iter()
            .filter_map(|(lit, subject)| lit.and_then(|lit| path_name::refusal(lit, subject)))
            .collect();

        if let Self::Adjacent {
            tag,
            content,
        } = self
            && tag == content
        {
            // no-coverage:start — attribute-validation error (invalid input never compiles)
            refusals.push(Error::new(
                name.span(),
                format!("`tag` and `content` are both \"{tag}\": the payload would replace the tag"),
            ));
            // no-coverage:stop
        }

        refusals
    }

    /// Whether the enum stores the payload of a variant at the name of its tag (external tagging),
    /// which a path must then carry as one name, as it must each alias of the variant.
    pub(super) fn is_external(&self) -> bool {
        matches!(self, Self::External)
    }

    /// Whether the enum stores no tag (payload bare, variants tried in order).
    pub(super) fn is_untagged(&self) -> bool {
        matches!(self, Self::Untagged)
    }

    /// Whether the tag lives inside the payload object (internal tagging).
    pub(super) fn is_internal(&self) -> bool {
        matches!(self, Self::Internal { .. })
    }

    /// Whether the enum stores the payload of a struct variant at its own vnode, beside the tag (internal) or bare
    /// (untagged): a flattened field of the variant is then loaded from there.
    pub(super) fn is_in_place(&self) -> bool {
        self.is_internal() || self.is_untagged()
    }

    /// The top-of-`store` statements after the vnode's place is vacated:
    /// object-shape the vnode for the tag-based reprs; leave it to each arm for `Untagged`.
    pub(super) fn store_prelude(&self) -> TokenStream {
        match self {
            Self::Untagged => quote! {},
            _ => quote! {
                ::arbordb::access::Writer::ensure_container(__writer, __at, false)?;
            },
        }
    }

    /// Store statement writing the variant tag — empty for External/Untagged,
    /// where there is no separate tag field.
    pub(super) fn tag_store(&self, variant_tag: &str) -> TokenStream {
        match self {
            Self::External | Self::Untagged => quote! {},
            Self::Adjacent {
                tag,
                ..
            }
            | Self::Internal {
                tag,
            } => {
                let path = child_name(&quote! { __at }, tag);

                quote! {
                    <::std::string::String as ::arbordb::data::AData>::store(
                        &::std::borrow::ToOwned::to_owned(#variant_tag),
                        __writer,
                        &#path,
                    )?;
                }
            }
        }
    }

    /// Store statement(s) for a unit variant's body.
    pub(super) fn unit_store(&self, variant_tag: &str) -> TokenStream {
        match self {
            // External: the tag IS the object key, carrying a `Null` value.
            Self::External => {
                let path = child_name(&quote! { __at }, variant_tag);

                quote! {
                    ::arbordb::access::Writer::put_scalar(__writer, &#path, ::arbordb::data::Scalar::Null)?;
                }
            }
            // Untagged: a bare `Null` at the vnode itself.
            Self::Untagged => quote! {
                ::arbordb::access::Writer::put_scalar(__writer, __at, ::arbordb::data::Scalar::Null)?;
            },
            // Tagged: just the tag field (a unit variant has no payload).
            Self::Adjacent {
                ..
            }
            | Self::Internal {
                ..
            } => self.tag_store(variant_tag),
        }
    }

    /// Where a variant that is not a unit stores its payload, an expression of type `&VPath`:
    /// under its tag (external), at `content` (adjacent), or at the enum's own vnode,
    /// beside the tag (internal) or bare (untagged).
    pub(super) fn payload_store(&self, variant_tag: &str) -> TokenStream {
        self.payload(quote! { #variant_tag })
    }

    /// Where a variant that is not a unit loads its payload from, an expression of type `&VPath`:
    /// under the tag that `tag_load` found (external), at `content` (adjacent), or at the enum's own vnode,
    /// beside the tag (internal) or bare (untagged).
    pub(super) fn payload_load(&self) -> TokenStream {
        self.payload(quote! { ::std::string::String::as_str(&__tag) })
    }

    /// Where a variant that is not a unit holds its payload, an expression of type `&VPath`,
    /// `tag` being that of the tag of the variant, a `&str`.
    fn payload(&self, tag: TokenStream) -> TokenStream {
        let at = quote! { __at };

        let path = match self {
            Self::External => child_name(&at, tag),
            Self::Adjacent {
                content,
                ..
            } => child_name(&at, content),
            Self::Internal {
                ..
            }
            | Self::Untagged => return at,
        };

        quote! { &#path }
    }

    /// Whether the payload of a tuple variant is the list of its elements:
    /// not that of a `newtype` one, which is its single element,
    /// nor any under internal tagging, which stores the elements in the object of the tag.
    pub(super) fn stores_list(&self, newtype: bool) -> bool {
        !newtype && !self.is_internal()
    }

    /// The path of the element of a tuple variant that is stored at `position`,
    /// in the payload that the generated code binds to `__payload`, an expression of type `&VPath`:
    /// the key named after the position, beside the tag (internal),
    /// else the payload itself for the single element of a `newtype` variant, or the position in its list.
    pub(super) fn element_path(&self, newtype: bool, position: usize) -> TokenStream {
        let payload = quote! { __payload };

        if newtype && !self.is_internal() {
            return payload;
        }

        let path = if self.is_internal() {
            child_name(&payload, position.to_string())
        } else {
            child_index(&payload, position as u64)
        };

        quote! { &#path }
    }

    /// The expression of the tag of the variant that stands at `at`, a `&VPath`, read through `reader`,
    /// of type `AdbResult<String>`, which returns on an error with `?`:
    /// the first name of the object there (external), or the text of the field that holds the tag (internal, adjacent).
    /// An untagged enum stores none, and always fails there.
    pub(super) fn tag_load(&self, container: &ContainerAttrs, reader: TokenStream, at: TokenStream) -> TokenStream {
        match self {
            Self::External => {
                let error = container.no_variant(&at, &quote! { ::core::option::Option::None });

                quote! {
                    ::core::option::Option::ok_or_else(
                        ::core::iter::Iterator::next(&mut ::core::iter::IntoIterator::into_iter(
                            ::arbordb::access::Reader::keys_at(#reader, #at)?,
                        )),
                        || #error,
                    )
                }
            }
            Self::Adjacent {
                tag,
                ..
            }
            | Self::Internal {
                tag,
            } => {
                let path = child_name(&at, tag);

                quote! { <::std::string::String as ::arbordb::data::AData>::load(#reader, &#path) }
            }
            Self::Untagged => quote! {
                ::core::result::Result::Err(::arbordb::AdbError::CannotAccess(
                    ::std::borrow::ToOwned::to_owned("an untagged enum stores no variant tag"),
                ))
            },
        }
    }
}
