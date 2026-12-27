//! Container-level `#[arbor(...)]` attributes (on the struct or enum itself).

use super::{given::Given, keys::Keys, rename::RenameRule, text::text};
use crate::{generics::Bounds, index::IndexAttr};

use proc_macro2::TokenStream;
use quote::quote;
use syn::{meta::ParseNestedMeta, Attribute, LitStr, Type, Result as SynResult};

/// A key of the `#[arbor(...)]` of a type. The table tells the shapes of a type that read it (`table::unused_on_type`).
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum TypeKey {
    /// `rename_all = "..."`.
    RenameAll,
    /// `from = "U"`.
    From,
    /// `into = "U"`.
    Into,
    /// `try_from = "U"`.
    TryFrom,
    /// `tag = "..."`.
    Tag,
    /// `content = "..."`.
    Content,
    /// `untagged`.
    Untagged,
    /// `expecting = "..."`.
    Expecting,
    /// `bound = "..."`.
    Bound,
    /// `index(...)`.
    Index,
    /// `positional`.
    Positional,
}

impl TypeKey {
    /// The key of `meta`, unless a type takes none of that name.
    fn of(meta: &ParseNestedMeta) -> SynResult<Self> {
        let name = meta.path.get_ident().map_or_default(ToString::to_string);

        match name.as_str() {
            "rename_all" => Ok(Self::RenameAll),
            "from" => Ok(Self::From),
            "into" => Ok(Self::Into),
            "try_from" => Ok(Self::TryFrom),
            "tag" => Ok(Self::Tag),
            "content" => Ok(Self::Content),
            "untagged" => Ok(Self::Untagged),
            "expecting" => Ok(Self::Expecting),
            "bound" => Ok(Self::Bound),
            "index" => Ok(Self::Index),
            "positional" => Ok(Self::Positional),
            // no-coverage:start — attribute-validation error (invalid input never compiles)
            _ => Err(meta.error("unknown arbor container attribute")),
            // no-coverage:stop
        }
    }
}

/// Parsed container attributes.
#[derive(Default)]
pub(crate) struct ContainerAttrs {
    /// The casing rule applied to every field name / variant tag lacking an
    /// explicit `rename`. Defaults to [`RenameRule::None`] (verbatim).
    pub(crate) rename_all: RenameRule,
    /// `from = "U"`: load the value by reading a `U` and converting it infallibly.
    from:                  Option<Type>,
    /// `into = "U"`: store the value as a `U`.
    into:                  Option<Type>,
    /// `try_from = "U"`: load the value by reading a `U` and converting it fallibly.
    try_from:              Option<Type>,
    /// `tag = "..."`: the field name carrying the variant tag (internal / adjacent),
    /// one that a path carries as one name (see `EnumRepr::names_refused`).
    tag:                   Option<LitStr>,
    /// `content = "..."`: the field name carrying the payload (adjacent tagging),
    /// one that a path carries as one name (see `EnumRepr::names_refused`).
    content:               Option<LitStr>,
    /// `untagged`: the payload is stored bare, with no variant tag.
    untagged:              bool,
    /// `expecting = "..."`: what the enum takes, which the error of a value that no variant takes tells.
    expecting:             Option<String>,
    /// `bound = "..."`: custom `where` predicates replacing the default `T: AData`
    /// on a generic type.
    bound:                 Option<Bounds>,
    /// `index(...)` declarations (repeatable), each a secondary index on this type,
    /// under a name of its own (`index::indexed_impl` refuses one named as an earlier one is).
    indexes:               Vec<IndexAttr>,
    /// `positional`: the struct is stored as the list of its fields, each at its position, rather than as an object.
    positional:            bool,
    /// The keys of the attributes above, in declaration order, each where the definition writes it.
    given:                 Vec<Given<TypeKey>>,
}

impl ContainerAttrs {
    /// Parses the `#[arbor(...)]` attributes attached to a container.
    /// It takes each key once, but `index(...)`: one given twice is refused, pointing at the second ([`Keys`]).
    /// Whether one does anything there depends on the shape of the type, which the table judges
    /// (`table::unused_on_type`).
    pub(crate) fn parse(attrs: &[Attribute]) -> SynResult<Self> {
        let mut out = Self::default();
        let mut keys = Keys::new("type", &[TypeKey::Index]);

        for attr in attrs {
            if !attr.path().is_ident("arbor") {
                continue;
            }

            attr.parse_nested_meta(|meta| {
                let key = TypeKey::of(&meta)?;
                keys.give(key, &meta.path)?;

                match key {
                    TypeKey::RenameAll => out.rename_all = RenameRule::from_lit(&text(&meta)?)?,
                    TypeKey::From => out.from = Some(text(&meta)?.parse()?),
                    TypeKey::Into => out.into = Some(text(&meta)?.parse()?),
                    TypeKey::TryFrom => out.try_from = Some(text(&meta)?.parse()?),
                    TypeKey::Tag => out.tag = Some(text(&meta)?),
                    TypeKey::Content => out.content = Some(text(&meta)?),
                    TypeKey::Untagged => out.untagged = true,
                    TypeKey::Expecting => out.expecting = Some(text(&meta)?.value()),
                    TypeKey::Bound => out.bound = Some(text(&meta)?.parse_with(Bounds::parse_terminated)?),
                    TypeKey::Index => {
                        let body;
                        syn::parenthesized!(body in meta.input);

                        out.indexes.push(IndexAttr::from_body(&body)?);
                    }
                    TypeKey::Positional => out.positional = true,
                }

                Ok(())
            })?;
        }

        out.given = keys.into_given();

        Ok(out)
    }

    /// The keys given to the type, in declaration order.
    pub(super) fn given(&self) -> &[Given<TypeKey>] {
        &self.given
    }

    /// The `into` target: the type the value is stored as.
    pub(crate) fn store_as(&self) -> Option<&Type> {
        self.into.as_ref()
    }

    /// The `from` target: the type `load` reconstructs from infallibly.
    pub(crate) fn load_from(&self) -> Option<&Type> {
        self.from.as_ref()
    }

    /// The `try_from` target: the type `load` reconstructs from fallibly.
    pub(crate) fn try_load_from(&self) -> Option<&Type> {
        self.try_from.as_ref()
    }

    /// Whether any of `from`/`into`/`try_from` makes this a delegated (stored-as-`U`) type.
    pub(crate) fn delegates(&self) -> bool {
        self.from.is_some() || self.into.is_some() || self.try_from.is_some()
    }

    /// The `tag` field name (internal / adjacent tagging).
    pub(crate) fn tag(&self) -> Option<&LitStr> {
        self.tag.as_ref()
    }

    /// The `content` field name (adjacent tagging).
    pub(crate) fn content(&self) -> Option<&LitStr> {
        self.content.as_ref()
    }

    /// Whether the enum is untagged.
    pub(crate) fn untagged(&self) -> bool {
        self.untagged
    }

    /// What the enum says that it expects (`expecting`), an expression of type `Option<&'static str>`.
    pub(crate) fn expecting(&self) -> TokenStream {
        match &self.expecting {
            Some(message) => quote! { ::core::option::Option::Some(#message) },
            None => quote! { ::core::option::Option::None },
        }
    }

    /// The error of a tagged enum none of whose variants takes the value at `at`, an expression of type `&VPath`,
    /// `tag` being that of the value, an expression of type `Option<String>`.
    pub(crate) fn no_variant(&self, at: &TokenStream, tag: &TokenStream) -> TokenStream {
        let expecting = self.expecting();

        quote! {
            ::arbordb::AdbError::VariantNotFound {
                path: ::core::clone::Clone::clone(#at),
                tag: #tag,
                expecting: #expecting,
            }
        }
    }

    /// Custom `bound` predicates that replace the default `T: AData` on a generic type.
    pub(crate) fn bound(&self) -> Option<&Bounds> {
        self.bound.as_ref()
    }

    /// The custom `bound` predicates, for the derive to name the type in place of each `Self`
    /// (`self_type::name_self`).
    pub(crate) fn bound_mut(&mut self) -> Option<&mut Bounds> {
        self.bound.as_mut()
    }

    /// The `index(...)` declarations on this type.
    pub(crate) fn indexes(&self) -> &[IndexAttr] {
        &self.indexes
    }

    /// Whether the struct is stored as the list of its fields, each at its position.
    pub(crate) fn positional(&self) -> bool {
        self.positional
    }
}
