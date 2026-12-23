//! Container-level `#[arbor(...)]` attributes (on the struct or enum itself).

use crate::{
    attr::{keys::Keys, rename::RenameRule},
    generics::Bounds,
    index::IndexAttr,
};

use proc_macro2::TokenStream;
use quote::quote;
use syn::{Attribute, Ident, LitStr, Type, Result as SynResult};

/// The keys of the container attributes that describe how the type itself is stored, or indexed,
/// by its own fields or variants: a type stored as another one takes none of them.
const LAYOUT_KEYS: [&str; 6] = ["rename_all", "tag", "content", "untagged", "expecting", "index"];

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
    /// one that a path carries as one name (see `EnumRepr::from_container`).
    tag:                   Option<LitStr>,
    /// `content = "..."`: the field name carrying the payload (adjacent tagging),
    /// one that a path carries as one name (see `EnumRepr::from_container`).
    content:               Option<LitStr>,
    /// `untagged`: the payload is stored bare, with no variant tag.
    untagged:              bool,
    /// `expecting = "..."`: overrides the "no variant matched" load error message.
    expecting:             Option<String>,
    /// `bound = "..."`: custom `where` predicates replacing the default `T: AData`
    /// on a generic type.
    bound:                 Option<Bounds>,
    /// `index(...)` declarations (repeatable), each a secondary index on this type,
    /// under a name of its own (`index::indexed_impl` refuses one named as an earlier one is).
    indexes:               Vec<IndexAttr>,
    /// The keys, as written, of the attributes above that describe how the type itself is stored, or indexed
    /// ([`LAYOUT_KEYS`]), in declaration order.
    layout:                Vec<Ident>,
}

impl ContainerAttrs {
    /// Parses the `#[arbor(...)]` attributes attached to a container.
    /// It takes each key once, but `index(...)`: one given twice is refused, pointing at the second ([`Keys`]).
    pub(crate) fn parse(attrs: &[Attribute]) -> SynResult<Self> {
        let mut out = Self::default();
        let mut keys = Keys::new("type", &["index"]);

        for attr in attrs {
            if !attr.path().is_ident("arbor") {
                continue;
            }

            attr.parse_nested_meta(|meta| {
                keys.give(&meta.path)?;

                if let Some(key) = meta.path.get_ident()
                    && LAYOUT_KEYS.iter().any(|layout| key == layout)
                {
                    out.layout.push(key.clone());
                }

                if meta.path.is_ident("rename_all") {
                    out.rename_all = RenameRule::from_lit(&meta.value()?.parse::<LitStr>()?)?;

                    return Ok(());
                }

                if meta.path.is_ident("from") {
                    out.from = Some(meta.value()?.parse::<LitStr>()?.parse()?);

                    return Ok(());
                }

                if meta.path.is_ident("into") {
                    out.into = Some(meta.value()?.parse::<LitStr>()?.parse()?);

                    return Ok(());
                }

                if meta.path.is_ident("try_from") {
                    out.try_from = Some(meta.value()?.parse::<LitStr>()?.parse()?);

                    return Ok(());
                }

                if meta.path.is_ident("tag") {
                    out.tag = Some(meta.value()?.parse::<LitStr>()?);

                    return Ok(());
                }

                if meta.path.is_ident("content") {
                    out.content = Some(meta.value()?.parse::<LitStr>()?);

                    return Ok(());
                }

                if meta.path.is_ident("untagged") {
                    out.untagged = true;

                    return Ok(());
                }

                if meta.path.is_ident("expecting") {
                    out.expecting = Some(meta.value()?.parse::<LitStr>()?.value());

                    return Ok(());
                }

                if meta.path.is_ident("bound") {
                    out.bound = Some(meta.value()?.parse::<LitStr>()?.parse_with(Bounds::parse_terminated)?);

                    return Ok(());
                }

                if meta.path.is_ident("index") {
                    let body;
                    syn::parenthesized!(body in meta.input);
                    out.indexes.push(IndexAttr::from_body(&body)?);

                    return Ok(());
                }

                // no-coverage:start — attribute-validation error (invalid input never compiles)
                Err(meta.error("unknown arbor container attribute"))
                // no-coverage:stop
            })?;
        }

        Ok(out)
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

    /// The error value for "no variant matched": the container's `expecting`
    /// message if set, otherwise `default`.
    pub(crate) fn no_match_error(&self, default: TokenStream) -> TokenStream {
        match &self.expecting {
            Some(message) => quote! { ::arbordb::AdbError::Corrupt(::std::string::String::from(#message)) },
            None => quote! { ::arbordb::AdbError::Corrupt(#default) },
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

    /// The keys, as written, of the attributes that describe how the type itself is stored, or indexed,
    /// by its own fields or variants — `rename_all`, `tag`, `content`, `untagged`, `expecting` and `index` —,
    /// in declaration order: a type stored as another one takes none of them.
    pub(crate) fn layout(&self) -> &[Ident] {
        &self.layout
    }
}
