//! Field-level `#[arbor(...)]` attributes: on a field of a struct, or of an enum variant.

use proc_macro2::TokenStream;
use quote::{quote, quote_spanned};
use syn::{meta::ParseNestedMeta, parse_quote_spanned, Attribute, LitStr, Path, Result as SynResult, Token};

use super::{
    default::FieldDefault,
    given::Given,
    keys::Keys,
    table::{unused_on_field, FieldSite},
    text::{path, text},
};

use crate::{
    field_type::FieldType,
    place::{on, on_type, over_type},
    refusal,
};

/// A key of the `#[arbor(...)]` of a field, or of an element of a tuple variant.
/// The table tells the fields that read it (`table::unused_on_field`).
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum FieldKey {
    /// `rename = "..."`.
    Rename,
    /// `alias = "..."`.
    Alias,
    /// `skip`.
    Skip,
    /// `skip_store`.
    SkipStore,
    /// `skip_load`.
    SkipLoad,
    /// `skip_store_if = "path"`.
    SkipStoreIf,
    /// `default`, or `default = "path"`.
    Default,
    /// `store_with = "path"`.
    StoreWith,
    /// `load_with = "path"`.
    LoadWith,
    /// `with = "module"`.
    With,
    /// `flatten`.
    Flatten,
}

impl FieldKey {
    /// The key of `meta`, unless a field takes none of that name.
    fn of(meta: &ParseNestedMeta) -> SynResult<Self> {
        let name = meta.path.get_ident().map_or_default(ToString::to_string);

        match name.as_str() {
            "rename" => Ok(Self::Rename),
            "alias" => Ok(Self::Alias),
            "skip" => Ok(Self::Skip),
            "skip_store" => Ok(Self::SkipStore),
            "skip_load" => Ok(Self::SkipLoad),
            "skip_store_if" => Ok(Self::SkipStoreIf),
            "default" => Ok(Self::Default),
            "store_with" => Ok(Self::StoreWith),
            "load_with" => Ok(Self::LoadWith),
            "with" => Ok(Self::With),
            "flatten" => Ok(Self::Flatten),
            // no-coverage:start — attribute-validation error (invalid input never compiles)
            _ => Err(meta.error("unknown arbor field attribute")),
            // no-coverage:stop
        }
    }
}

/// Parsed field attributes.
#[derive(Default)]
pub(crate) struct FieldAttrs {
    /// An explicit stored name, overriding the container's `rename_all`:
    /// one that a path carries as one name (see `fields::names_carried`).
    rename:        Option<LitStr>,
    /// Extra names accepted on load, in declaration order. The stored name is
    /// always the primary one; aliases are load-only.
    /// Each is one that a path carries as one name (see `fields::names_carried`),
    /// and one that the field reads nowhere before it (see `fields::aliases_apart`):
    /// neither the name at which it is stored, nor an earlier alias.
    aliases:       Vec<LitStr>,
    /// Never store or load this field; load produces the default.
    skip:          bool,
    /// Never store this field; load produces the default (like `skip`).
    skip_store:    bool,
    /// Store this field, but never read it on load; load produces the default.
    skip_load:     bool,
    /// Skip storing when this predicate (`fn(&T) -> bool`) returns true:
    /// the value then misses the field, which loads with its default, and which an index column reads as `Null`.
    skip_store_if: Option<Path>,
    /// How to produce the value on load when the vnode is absent or the field is skipped.
    /// An index column never reads it, and reads an absent vnode as `Null`.
    field_default: Option<FieldDefault>,
    /// Custom store function replacing `AData::store`: that of `store_with = "path"`, or the `store` of `with`.
    store_with:    Option<Path>,
    /// Custom load function replacing `AData::load`: that of `load_with = "path"`, or the `load` of `with`.
    load_with:     Option<Path>,
    /// Module supplying both `store` and `load` (`with = "module"`); sugar for the
    /// two above, which then hold its functions.
    with:          Option<Path>,
    /// Flatten the field's value into the parent's vnode — stored and loaded at the parent's path
    /// rather than a named child. Its type must be `AFlatten`, stored as an object that merges into the parent's.
    flatten:       bool,
    /// The keys of the attributes above, in declaration order, each where the definition writes it.
    given:         Vec<Given<FieldKey>>,
}

impl FieldAttrs {
    /// Parses the `#[arbor(...)]` attributes attached to a field, or to an element of a tuple variant, at `site`.
    /// It takes each key once, but `alias`: one given twice is refused, pointing at the second ([`Keys`]).
    /// It refuses as well, all of them at once, each that does nothing there, as the table judges it
    /// ([`unused_on_field`]): the field reads every attribute that it keeps.
    pub(crate) fn parse(attrs: &[Attribute], site: FieldSite) -> SynResult<Self> {
        let mut out = Self::default();
        let mut keys = Keys::new(site.noun(), &[FieldKey::Alias]);

        for attr in attrs {
            if !attr.path().is_ident("arbor") {
                continue;
            }

            attr.parse_nested_meta(|meta| {
                let key = FieldKey::of(&meta)?;
                keys.give(key, &meta.path)?;

                match key {
                    FieldKey::Rename => out.rename = Some(text(&meta)?),
                    FieldKey::Alias => out.aliases.push(text(&meta)?),
                    FieldKey::Skip => out.skip = true,
                    FieldKey::SkipStore => out.skip_store = true,
                    FieldKey::SkipLoad => out.skip_load = true,
                    FieldKey::SkipStoreIf => out.skip_store_if = Some(path(&meta)?),
                    FieldKey::Default => {
                        out.field_default = Some(if meta.input.peek(Token![=]) {
                            FieldDefault::Path(path(&meta)?)
                        } else {
                            FieldDefault::Trait
                        });
                    }
                    FieldKey::StoreWith => out.store_with = Some(path(&meta)?),
                    FieldKey::LoadWith => out.load_with = Some(path(&meta)?),
                    FieldKey::With => out.with = Some(path(&meta)?),
                    FieldKey::Flatten => out.flatten = true,
                }

                Ok(())
            })?;
        }

        out.given = keys.into_given();
        refusal::all(unused_on_field(&out, site))?;

        // The table refuses a function given beside the module, so neither of these takes the place of one.
        if let Some(module) = &out.with {
            out.store_with = Some(parse_quote_spanned! { on(module) => #module::store });
            out.load_with = Some(parse_quote_spanned! { on(module) => #module::load });
        }

        Ok(out)
    }

    /// The keys given to the field, in declaration order.
    pub(super) fn given(&self) -> &[Given<FieldKey>] {
        &self.given
    }

    /// The explicit stored name (`rename = "..."`), if set.
    pub(crate) fn rename(&self) -> Option<&LitStr> {
        self.rename.as_ref()
    }

    /// Extra names accepted on load, in declaration order:
    /// the field loads from each, since one that is never loaded takes none ([`unused_on_field`]).
    pub(crate) fn aliases(&self) -> &[LitStr] {
        &self.aliases
    }

    /// The `skip_store_if = "path"` predicate (`fn(&T) -> bool`), if set.
    pub(crate) fn skip_store_if(&self) -> Option<&Path> {
        self.skip_store_if.as_ref()
    }

    /// The `default` / `default = "path"` load fallback, if set.
    pub(crate) fn field_default(&self) -> Option<&FieldDefault> {
        self.field_default.as_ref()
    }

    /// The attribute that leaves the field out of the value, never stored — `skip`, else `skip_store` —, if any.
    /// A field never stored is never loaded either.
    pub(crate) fn left_out_by(&self) -> Option<&'static str> {
        if self.skip {
            return Some("skip");
        }

        self.skip_store.then_some("skip_store")
    }

    /// The attribute that leaves the field out of the load, which produces its default instead
    /// — `skip`, `skip_store`, else `skip_load` —, if any.
    pub(super) fn unloaded_by(&self) -> Option<&'static str> {
        self.left_out_by().or(self.skip_load.then_some("skip_load"))
    }

    /// Whether the field has a stored vnode — written on store, navigable by an
    /// accessor, listed in `Desc`. False for `skip` / `skip_store`.
    pub(crate) fn in_shape(&self) -> bool {
        self.left_out_by().is_none()
    }

    /// Whether the field's value is read from its vnode on load. False for
    /// `skip` / `skip_store` / `skip_load` — those produce the default instead.
    pub(crate) fn loads_from_node(&self) -> bool {
        self.unloaded_by().is_none()
    }

    /// The default-value expression of the field, whose type is `ty`: `path()` for `default = "path"`, else
    /// `Default::default()` (for `default`, `skip`, `skip_store`, or `skip_load`).
    /// An error about it points at the path, or at the type.
    ///
    /// It stands where a value of the type is asked for, and before the load of the field where it stands in for it:
    /// the compiler then tells a default of another type by the two types,
    /// where it would tell one that came second as an arm that the first does not match.
    pub(crate) fn default_expr(&self, ty: &FieldType) -> TokenStream {
        match &self.field_default {
            Some(FieldDefault::Path(path)) => quote_spanned! { on(path) => #path() },
            _ => {
                let default = over_type(quote! { ::core::default::Default::default }, ty);

                quote_spanned! { on_type(ty) => #default() }
            }
        }
    }

    /// Whether `with` names a module that both stores and loads the field.
    pub(super) fn has_with(&self) -> bool {
        self.with.is_some()
    }

    /// The custom store function: that of `store_with`, or the `store` of the module of `with`, if there is one.
    pub(crate) fn store_fn(&self) -> Option<&Path> {
        self.store_with.as_ref()
    }

    /// The custom load function: that of `load_with`, or the `load` of the module of `with`, if there is one.
    pub(crate) fn load_fn(&self) -> Option<&Path> {
        self.load_with.as_ref()
    }

    /// Whether the field is flattened into the parent's vnode (stored and loaded at
    /// the parent's path rather than a named child).
    pub(crate) fn is_flatten(&self) -> bool {
        self.flatten
    }

    /// Whether only a `Writer` takes the field, which has then no bytes that the derive writes straight away
    /// (`encoding`): a function of the user's own stores it, or it is flattened.
    /// A field that is never stored is neither ([`unused_on_field`]).
    pub(crate) fn needs_writer(&self) -> bool {
        self.store_with.is_some() || self.flatten
    }
}
