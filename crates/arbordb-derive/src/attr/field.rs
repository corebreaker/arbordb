//! Field-level `#[arbor(...)]` attributes: on a field of a struct, or of an enum variant.

use super::{default::FieldDefault, keys::Keys};
use crate::refusal;

use proc_macro2::{Span, TokenStream};
use quote::quote;
use syn::{spanned::Spanned, parse_quote, Attribute, Error, LitStr, Path, Result as SynResult, Token};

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
    /// Custom store function (`store_with = "path"`) replacing `AData::store`.
    store_with:    Option<Path>,
    /// Custom load function (`load_with = "path"`) replacing `AData::load`.
    load_with:     Option<Path>,
    /// Module supplying both `store` and `load` (`with = "module"`); sugar for the
    /// two above.
    with:          Option<Path>,
    /// Flatten the field's value into the parent's vnode — stored and loaded at the parent's path
    /// rather than a named child. Its type must be `AFlatten`, stored as an object that merges into the parent's.
    flatten:       Option<Span>,
}

impl FieldAttrs {
    /// Parses the `#[arbor(...)]` attributes attached to a field, or to an element of a tuple variant,
    /// as `site` names it: `field` or `element`.
    /// It takes each key once, but `alias`: one given twice is refused, pointing at the second ([`Keys`]).
    pub(crate) fn parse(attrs: &[Attribute], site: &'static str) -> SynResult<Self> {
        let mut out = Self::default();
        let mut keys = Keys::new(site, &["alias"]);

        for attr in attrs {
            if !attr.path().is_ident("arbor") {
                continue;
            }

            attr.parse_nested_meta(|meta| {
                keys.give(&meta.path)?;

                if meta.path.is_ident("rename") {
                    out.rename = Some(meta.value()?.parse::<LitStr>()?);

                    return Ok(());
                }

                if meta.path.is_ident("alias") {
                    out.aliases.push(meta.value()?.parse::<LitStr>()?);

                    return Ok(());
                }

                if meta.path.is_ident("skip") {
                    out.skip = true;

                    return Ok(());
                }

                if meta.path.is_ident("skip_store") {
                    out.skip_store = true;

                    return Ok(());
                }

                if meta.path.is_ident("skip_load") {
                    out.skip_load = true;

                    return Ok(());
                }

                if meta.path.is_ident("skip_store_if") {
                    out.skip_store_if = Some(meta.value()?.parse::<LitStr>()?.parse()?);

                    return Ok(());
                }

                if meta.path.is_ident("default") {
                    out.field_default = Some(if meta.input.peek(Token![=]) {
                        FieldDefault::Path(meta.value()?.parse::<LitStr>()?.parse()?)
                    } else {
                        FieldDefault::Trait
                    });

                    return Ok(());
                }

                if meta.path.is_ident("store_with") {
                    out.store_with = Some(meta.value()?.parse::<LitStr>()?.parse()?);

                    return Ok(());
                }

                if meta.path.is_ident("load_with") {
                    out.load_with = Some(meta.value()?.parse::<LitStr>()?.parse()?);

                    return Ok(());
                }

                if meta.path.is_ident("with") {
                    out.with = Some(meta.value()?.parse::<LitStr>()?.parse()?);

                    return Ok(());
                }

                if meta.path.is_ident("flatten") {
                    out.flatten = Some(meta.path.span());

                    return Ok(());
                }

                // no-coverage:start — attribute-validation error (invalid input never compiles)
                Err(meta.error("unknown arbor field attribute"))
                // no-coverage:stop
            })?;
        }

        out.check_conflicts(site)?;

        Ok(out)
    }

    /// The explicit stored name (`rename = "..."`), if set.
    pub(crate) fn rename(&self) -> Option<&LitStr> {
        self.rename.as_ref()
    }

    /// Extra names accepted on load, in declaration order:
    /// the field loads from each, since one that is never loaded takes none ([`Self::unused`]).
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
    fn unloaded_by(&self) -> Option<&'static str> {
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

    /// The default-value expression: `path()` for `default = "path"`, else
    /// `Default::default()` (for `default`, `skip`, `skip_store`, or `skip_load`).
    pub(crate) fn default_expr(&self) -> TokenStream {
        match &self.field_default {
            Some(FieldDefault::Path(path)) => quote! { #path() },
            _ => quote! { ::core::default::Default::default() },
        }
    }

    /// The custom store function: `store_with`, else `with`'s `::store`, else none.
    pub(crate) fn store_fn(&self) -> Option<Path> {
        if let Some(path) = &self.store_with {
            return Some(path.clone());
        }

        self.with.as_ref().map(|module| parse_quote! { #module::store })
    }

    /// The custom load function: `load_with`, else `with`'s `::load`, else none.
    pub(crate) fn load_fn(&self) -> Option<Path> {
        if let Some(path) = &self.load_with {
            return Some(path.clone());
        }

        self.with.as_ref().map(|module| parse_quote! { #module::load })
    }

    /// Whether the field is flattened into the parent's vnode (stored and loaded at
    /// the parent's path rather than a named child).
    pub(crate) fn is_flatten(&self) -> bool {
        self.flatten.is_some()
    }

    /// Rejects, on an element of a tuple variant, the attributes that only a named field takes:
    /// the element is stored at its position, rather than at a name, and in no object of its own.
    pub(crate) fn check_positional(&self) -> SynResult<()> {
        if let Some(rename) = &self.rename {
            // no-coverage:start — attribute-validation error (invalid input never compiles)
            return Err(Error::new_spanned(
                rename,
                "`rename` does not apply to an element of a tuple variant, which is stored at its position",
            ));
            // no-coverage:stop
        }

        if let Some(alias) = self.aliases.first() {
            // no-coverage:start — attribute-validation error (invalid input never compiles)
            return Err(Error::new_spanned(
                alias,
                "`alias` does not apply to an element of a tuple variant, which is loaded from its position",
            ));
            // no-coverage:stop
        }

        if let Some(span) = self.flatten {
            // no-coverage:start — attribute-validation error (invalid input never compiles)
            return Err(Error::new(
                span,
                "`flatten` does not apply to an element of a tuple variant, which is stored at its position: \
                 only a named field merges into the object that holds it",
            ));
            // no-coverage:stop
        }

        Ok(())
    }

    /// Rejects attribute combinations that cannot both hold,
    /// then each attribute that the field, or the element, as `site` names it, has no use for, all of them at once,
    /// as `skip`, `skip_store` or `skip_load` leaves it out ([`Self::unused`]).
    fn check_conflicts(&self, site: &str) -> SynResult<()> {
        // A flattened field has no named vnode of its own, so no other attribute applies.
        if let Some(span) = self.flatten
            && (self.rename.is_some()
                || !self.aliases.is_empty()
                || self.skip
                || self.skip_store
                || self.skip_load
                || self.skip_store_if.is_some()
                || self.field_default.is_some()
                || self.with.is_some()
                || self.store_with.is_some()
                || self.load_with.is_some())
        {
            // no-coverage:start — attribute-validation error (invalid input never compiles)
            return Err(Error::new(
                span,
                "`flatten` cannot be combined with other field attributes",
            ));
            // no-coverage:stop
        }

        // `with` already sets both sides; an explicit `store_with`/`load_with` is redundant.
        if self.with.is_some()
            && let Some(dup) = self.store_with.as_ref().or(self.load_with.as_ref())
        {
            // no-coverage:start — attribute-validation error (invalid input never compiles)
            return Err(Error::new_spanned(
                dup,
                "`store_with`/`load_with` cannot be combined with `with`",
            ));
            // no-coverage:stop
        }

        refusal::all(self.unused(site))
    }

    /// Refuses each attribute that the field, or the element, as `site` names it, has no use for,
    /// each pointing at its value:
    /// where `skip` or `skip_store` leaves it out of the value, never stored, nor loaded,
    /// its `rename`, its `skip_store_if` and its `store_with`;
    /// where it is never loaded, `skip_load` included, each of its aliases, its `load_with` and its `with`.
    /// Each would compile and change nothing, though it reads as one that applies:
    /// the derive never resolves the path that one holds, which would not even have to name a function.
    /// The field keeps its `default`, which it loads instead.
    fn unused(&self, site: &str) -> Vec<Error> {
        let mut refusals = Vec::new();

        if let Some(skip) = self.left_out_by() {
            if let Some(rename) = &self.rename {
                // no-coverage:start — attribute-validation error (invalid input never compiles)
                refusals.push(Error::new_spanned(
                    rename,
                    format!("`rename` conflicts with `{skip}`: the {site} is never stored, nor loaded"),
                ));
                // no-coverage:stop
            }

            if let Some(predicate) = &self.skip_store_if {
                // no-coverage:start — attribute-validation error (invalid input never compiles)
                refusals.push(Error::new_spanned(
                    predicate,
                    format!("`skip_store_if` conflicts with `{skip}`: the {site} is never stored"),
                ));
                // no-coverage:stop
            }

            if let Some(store) = &self.store_with {
                // no-coverage:start — attribute-validation error (invalid input never compiles)
                refusals.push(Error::new_spanned(
                    store,
                    format!("`store_with` conflicts with `{skip}`: the {site} is never stored"),
                ));
                // no-coverage:stop
            }
        }

        if let Some(skip) = self.unloaded_by() {
            for alias in &self.aliases {
                // no-coverage:start — attribute-validation error (invalid input never compiles)
                refusals.push(Error::new_spanned(
                    alias,
                    format!("`alias` conflicts with `{skip}`: the {site} is never loaded"),
                ));
                // no-coverage:stop
            }

            if let Some(load) = &self.load_with {
                // no-coverage:start — attribute-validation error (invalid input never compiles)
                refusals.push(Error::new_spanned(
                    load,
                    format!("`load_with` conflicts with `{skip}`: the {site} is never loaded"),
                ));
                // no-coverage:stop
            }

            // `with` stores the field as well: beside `skip_load` alone, `store_with` would store it.
            if let Some(module) = &self.with {
                // no-coverage:start — attribute-validation error (invalid input never compiles)
                let never = if self.in_shape() {
                    "loaded"
                } else {
                    "stored, nor loaded"
                };

                refusals.push(Error::new_spanned(
                    module,
                    format!("`with` conflicts with `{skip}`: the {site} is never {never}"),
                ));
                // no-coverage:stop
            }
        }

        refusals
    }
}
