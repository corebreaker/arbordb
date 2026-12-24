//! The enum representation (serde-style tagging) and its per-repr codegen helpers.
//!
//! `External` (the default) keys the payload under the variant tag; `Internal`
//! stores the tag in a named field alongside a flattened payload; `Adjacent`
//! stores the tag and the payload in two named fields; `Untagged` stores the
//! payload bare and, on load, tries each variant in declaration order.

use super::tagging::Tagging;
use crate::{attr::ContainerAttrs, path_name};

use proc_macro2::TokenStream;
use quote::quote;
use syn::{Error, Ident, LitStr};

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

    /// The top-of-`store` statements after the vnode's place is vacated:
    /// object-shape the vnode for the tag-based reprs; leave it to each arm for `Untagged`.
    pub(super) fn store_prelude(&self) -> TokenStream {
        match self {
            Self::Untagged => quote! {},
            _ => quote! {
                ::arbordb::access::Writer::ensure_container(writer, at, false)?;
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
            } => quote! {
                ::arbordb::data::AData::store(
                    &::std::string::String::from(#variant_tag),
                    writer,
                    &at.child_name(#tag),
                )?;
            },
        }
    }

    /// Store statement(s) for a unit variant's body.
    pub(super) fn unit_store(&self, variant_tag: &str) -> TokenStream {
        match self {
            // External: the tag IS the object key, carrying a `Null` value.
            Self::External => quote! {
                ::arbordb::access::Writer::put_scalar(
                    writer,
                    &at.child_name(#variant_tag),
                    ::arbordb::data::Scalar::Null,
                )?;
            },
            // Untagged: a bare `Null` at the vnode itself.
            Self::Untagged => quote! {
                ::arbordb::access::Writer::put_scalar(writer, at, ::arbordb::data::Scalar::Null)?;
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
        match self {
            Self::External => quote! { &at.child_name(#variant_tag) },
            Self::Adjacent {
                content,
                ..
            } => quote! { &at.child_name(#content) },
            Self::Internal {
                ..
            }
            | Self::Untagged => quote! { at },
        }
    }

    /// Where a variant that is not a unit loads its payload from, an expression of type `&VPath`:
    /// under the tag that `tag_load` found (external), at `content` (adjacent), or at the enum's own vnode,
    /// beside the tag (internal) or bare (untagged).
    pub(super) fn payload_load(&self) -> TokenStream {
        match self {
            Self::External => quote! { &at.child_name(__tag.as_str()) },
            Self::Adjacent {
                content,
                ..
            } => quote! { &at.child_name(#content) },
            Self::Internal {
                ..
            }
            | Self::Untagged => quote! { at },
        }
    }

    /// The path of the element of a tuple variant that is stored at `position`,
    /// in the payload that the generated code binds to `__payload`, an expression of type `&VPath`:
    /// the key named after the position, beside the tag (internal),
    /// else the payload itself for the single element of a `newtype` variant, or the position in its list.
    pub(super) fn element_path(&self, newtype: bool, position: usize) -> TokenStream {
        if self.is_internal() {
            let key = position.to_string();

            return quote! { &__payload.child_name(#key) };
        }

        if newtype {
            return quote! { __payload };
        }

        let index = position as u64;

        quote! { &__payload.child_index(#index) }
    }

    /// Statements binding `__tag: String` ahead of the load match (tag-based reprs only).
    pub(super) fn tag_load(&self) -> TokenStream {
        match self {
            Self::External => quote! {
                let __tag = ::arbordb::access::Reader::keys_at(reader, at)?
                    .into_iter()
                    .next()
                    .ok_or_else(|| {
                        ::arbordb::AdbError::Corrupt(::std::string::String::from("enum vnode has no variant tag"))
                    })?;
            },
            Self::Adjacent {
                tag,
                ..
            }
            | Self::Internal {
                tag,
            } => quote! {
                let __tag = <::std::string::String as ::arbordb::data::AData>::load(reader, &at.child_name(#tag))?;
            },
            Self::Untagged => unreachable!("untagged enums do not match on a tag"),
        }
    }

    /// The body of the accessor `variant()`; `handle` is `self.reader`/`self.writer`.
    pub(super) fn variant_body(&self, handle: TokenStream) -> TokenStream {
        match self {
            Self::External => quote! {
                ::arbordb::access::Reader::keys_at(&#handle, &self.base)?
                    .into_iter()
                    .next()
                    .ok_or_else(|| {
                        ::arbordb::AdbError::Corrupt(::std::string::String::from("enum vnode has no variant tag"))
                    })
            },
            Self::Adjacent {
                tag,
                ..
            }
            | Self::Internal {
                tag,
            } => quote! {
                <::std::string::String as ::arbordb::data::AData>::load(&#handle, &self.base.child_name(#tag))
            },
            Self::Untagged => quote! {
                ::core::result::Result::Err(::arbordb::AdbError::CannotAccess(
                    ::std::string::String::from("an untagged enum stores no variant tag"),
                ))
            },
        }
    }
}
