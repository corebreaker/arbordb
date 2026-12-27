//! Extraction of the named fields of a struct, or of a struct variant of an enum,
//! with their `#[arbor(...)]` naming applied, or, for a positional struct, with their positions.

use crate::{
    attr::{table::FieldSite, ContainerAttrs, FieldAttrs, RenameRule},
    derived_name::used,
    field_type::FieldType,
    missing::Part,
    path_name,
    positions::{none_shifted, positions},
    refusal,
    vpath::{child_index, child_name},
};

use proc_macro2::{Span, TokenStream};
use syn::{ext::IdentExt, Data, DeriveInput, Fields, FieldsNamed, Ident, LitStr, Result as SynResult};

/// One named field of the derived struct, or of a struct variant of the derived enum.
pub(crate) struct Field<'a> {
    /// The field identifier.
    ident:    &'a Ident,
    /// The field type, with the code by which the derive names it.
    ty:       FieldType<'a>,
    /// The stored vnode name: an explicit `rename`, else the container's
    /// `rename_all` applied to the identifier, else the identifier verbatim — a raw one without its `r#`.
    /// In a positional struct, it is the identifier, which no value holds.
    name:     String,
    /// The field's parsed `#[arbor(...)]` attributes (aliases, skip family, default).
    attrs:    FieldAttrs,
    /// The position of the field in the list of a positional struct,
    /// or `None` for one that the struct never stores, and for any field that an object holds.
    position: Option<usize>,
}

impl<'a> Field<'a> {
    /// The field identifier, as the definition writes it: a refusal names it, and points at it.
    pub(crate) fn ident(&self) -> &'a Ident {
        self.ident
    }

    /// The field identifier, as an expression or a pattern of the derive uses it ([`used`]).
    pub(crate) fn used_ident(&self) -> Ident {
        used(self.ident)
    }

    /// The field type, with the code by which the derive names it.
    pub(crate) fn ty(&self) -> &FieldType<'a> {
        &self.ty
    }

    /// The stored vnode name (rename-aware; see the struct docs).
    pub(crate) fn name(&self) -> &str {
        &self.name
    }

    /// The field's parsed `#[arbor(...)]` attributes.
    pub(crate) fn attrs(&self) -> &FieldAttrs {
        &self.attrs
    }

    /// The field as one part of the container that holds it ([`Part`]).
    pub(crate) fn part(&self) -> Part<'_> {
        (&self.ty, &self.attrs)
    }

    /// The position of the field in the list of a positional struct, or `None` for one that the struct never stores,
    /// and for any field that an object holds.
    pub(crate) fn position(&self) -> Option<usize> {
        self.position
    }

    /// The path of the vnode of the field in the container that holds it, at `container`, an expression of type
    /// `&VPath`: one of type `VPath`, which ends with its position in a list, or with its name in an object.
    /// The field must have a vnode of its own ([`has_own_vnode`](Self::has_own_vnode)).
    pub(crate) fn path(&self, container: &TokenStream) -> TokenStream {
        match self.position {
            Some(position) => child_index(container, position as u64),
            None => child_name(container, self.name()),
        }
    }

    /// Whether the field has a vnode of its own, a child of the container that holds it, at its name or at its
    /// position: a field in shape, which `skip_store_if` may yet skip, and not flattened.
    pub(crate) fn has_own_vnode(&self) -> bool {
        self.attrs.in_shape() && !self.attrs.is_flatten()
    }
}

/// Extracts the named fields of a struct, rejecting the shapes not yet supported
/// and resolving each field's stored name from its `#[arbor(...)]` attributes and the container's `rename_all`.
/// A path must carry the `rename` and each alias of a field as one name (see [`names_carried`]),
/// two fields that the struct stores may not share a name (see [`distinct_names`]),
/// nor may a field take an alias at a name that it reads before, or at the name of another (see [`aliases_apart`]).
/// A positional struct stores each at its position instead, and none may shift another (see [`resolve_positions`]).
pub(crate) fn named_fields<'a>(input: &'a DeriveInput, container: &ContainerAttrs) -> SynResult<Vec<Field<'a>>> {
    let Data::Struct(data) = &input.data else {
        // no-coverage:start — dispatch guarantees a struct here (invalid input never compiles)
        return Err(syn::Error::new(
            Span::call_site(),
            "#[derive(AData)] expected a struct here",
        ));
        // no-coverage:stop
    };

    let Fields::Named(named) = &data.fields else {
        // no-coverage:start — attribute-validation error (invalid input never compiles)
        return Err(syn::Error::new(
            Span::call_site(),
            "#[derive(AData)] supports only structs with named fields",
        ));
        // no-coverage:stop
    };

    if container.positional() {
        return resolve_positions(named);
    }

    resolve(named, container.rename_all)
}

/// Extracts the fields of a struct variant, resolving each field's stored name from its `#[arbor(...)]` attributes:
/// the container's `rename_all` renames the tags of the variants, and leaves their fields at their identifiers.
/// A path must carry the `rename` and each alias of a field as one name (see [`names_carried`]),
/// two fields that the variant stores may not share a name (see [`distinct_names`]),
/// nor may a field take an alias at a name that it reads before, or at the name of another (see [`aliases_apart`]).
pub(crate) fn variant_fields(named: &FieldsNamed) -> SynResult<Vec<Field<'_>>> {
    resolve(named, RenameRule::None)
}

/// Pairs each of the `named` fields with its parsed `#[arbor(...)]` attributes and the name at which it is stored:
/// its `rename`, else `rename_all` applied to its identifier,
/// a raw one without its `r#` (a field `r#type` is stored at `type`).
fn resolve(named: &FieldsNamed, rename_all: RenameRule) -> SynResult<Vec<Field<'_>>> {
    let fields = refusal::gather(named.named.iter().map(|field| {
        let ident = field.ident.as_ref().expect("a named field has an identifier");
        let attrs = FieldAttrs::parse(&field.attrs, FieldSite::Named)?;
        let name = attrs
            .rename()
            .map(LitStr::value)
            .unwrap_or_else(|| rename_all.apply_to_field(&ident.unraw().to_string()));

        Ok(Field {
            ident,
            ty: FieldType::of(&field.ty),
            name,
            attrs,
            position: None,
        })
    }))?;

    names_carried(&fields)?;
    distinct_names(&fields)?;
    aliases_apart(&fields)?;

    Ok(fields)
}

/// Pairs each of the `named` fields of a positional struct with its parsed `#[arbor(...)]` attributes
/// and its position among those that the struct stores (see [`positions`]):
/// none may be left out of some values alone, where the fields after it would take its position ([`none_shifted`]).
/// None takes an attribute that would name it (`attr::table`): its identifier alone tells it from the others.
fn resolve_positions(named: &FieldsNamed) -> SynResult<Vec<Field<'_>>> {
    let attrs = named
        .named
        .iter()
        .map(|field| FieldAttrs::parse(&field.attrs, FieldSite::Positional));
    let attrs = refusal::gather(attrs)?;

    none_shifted(&attrs.iter().collect::<Vec<_>>(), "field", "a positional struct")?;

    let positions = positions(&attrs);
    let fields = named.named.iter().zip(attrs).zip(positions);

    Ok(fields
        .map(|((field, attrs), position)| {
            let ident = field.ident.as_ref().expect("a named field has an identifier");

            Field {
                ident,
                ty: FieldType::of(&field.ty),
                name: ident.unraw().to_string(),
                attrs,
                position,
            }
        })
        .collect())
}

/// Rejects a `rename` or an `alias` of a field that a path cannot carry as one name,
/// all of them at once, each pointing at the name (see [`path_name`]):
/// the empty name, `.` and `..`, or a name that holds a `/`, a `[` or a `]`.
/// A field stored at `.` or `..`, or loaded from there, would read the object that holds it, or its parent:
/// a path takes either for a step, not for a name.
/// An index column on a field stored at any other such name, or loaded from it, would read another path,
/// since the registry records a column, and each of its aliases, as its text.
/// The identifier of a field, under any `rename_all`, is always a name that a path carries.
fn names_carried(fields: &[Field]) -> SynResult<()> {
    let mut refusals = Vec::new();

    for field in fields {
        let ident = field.ident();

        if let Some(rename) = field.attrs().rename() {
            refusals.extend(path_name::refusal(rename, format_args!("field `{ident}` is stored at")));
        }

        for alias in field.attrs().aliases() {
            refusals.extend(path_name::refusal(alias, format_args!("field `{ident}` has the alias")));
        }
    }

    refusal::all(refusals)
}

/// Rejects a field stored at the name of another one that the struct or the variant stores,
/// whether both names are their identifiers, renamed, or renamed by `rename_all`:
/// the value holds one vnode per name, so one of the two would be lost.
/// A field that is not stored (out of shape), or that is flattened (stored at the object that holds it), has no name.
/// The names of a flattened field's type are known in a constant only,
/// where the derive checks the other fields against them (`flatten::shadowing_checks`).
fn distinct_names(fields: &[Field]) -> SynResult<()> {
    let stored = || fields.iter().filter(|field| field.has_own_vnode());

    for (position, field) in stored().enumerate() {
        if let Some(first) = stored().take(position).find(|first| first.name() == field.name()) {
            // no-coverage:start — attribute-validation error (invalid input never compiles)
            return Err(syn::Error::new(
                field.ident().span(),
                format!(
                    "field `{}` is stored at the name \"{}\", as field `{}` is: a value holds one vnode per name",
                    field.ident(),
                    field.name(),
                    first.ident(),
                ),
            ));
            // no-coverage:stop
        }
    }

    Ok(())
}

/// Rejects an alias at a name that its field reads before it, or at the name of another field
/// that the struct or the variant stores, all of them at once, each pointing at the alias:
/// at the name at which the field is stored, or at an alias given to it before,
/// the alias is tried only where nothing stands at that name, and so reads nothing else;
/// at the name of another field, it would load the other's value where the field is missing,
/// from the object that holds both.
/// Two fields may share an alias at a name where neither is stored, that of a field which the two replace:
/// each loads from it.
/// A field that never loads from its vnode (`skip`, `skip_store`, `skip_load`) takes none (`attr::table`).
/// The names and aliases of a flattened field's type are known in a constant only,
/// where the derive checks the other fields against them (`flatten::alias_checks`).
fn aliases_apart(fields: &[Field]) -> SynResult<()> {
    let stored_at = |name: &str| {
        fields
            .iter()
            .find(|stored| stored.has_own_vnode() && stored.name() == name)
    };
    let mut refusals = Vec::new();

    for field in fields {
        let (ident, aliases) = (field.ident(), field.attrs().aliases());

        for (position, alias) in aliases.iter().enumerate() {
            let name = alias.value();

            if name == field.name() {
                // no-coverage:start — attribute-validation error (invalid input never compiles)
                refusals.push(syn::Error::new(
                    alias.span(),
                    format!(
                        "field `{ident}` has the alias \"{name}\", at which it is stored: \
                         `{ident}` is read there before any alias, so the alias reads nothing else"
                    ),
                ));
                // no-coverage:stop
            } else if let Some(other) = stored_at(&name) {
                // no-coverage:start — attribute-validation error (invalid input never compiles)
                let other = other.ident();

                refusals.push(syn::Error::new(
                    alias.span(),
                    format!(
                        "field `{ident}` has the alias \"{name}\", at which field `{other}` is stored: \
                         where `{ident}` is missing, it would load the value of `{other}`"
                    ),
                ));
                // no-coverage:stop
            } else if aliases[..position].iter().any(|earlier| earlier.value() == name) {
                // no-coverage:start — attribute-validation error (invalid input never compiles)
                refusals.push(syn::Error::new(
                    alias.span(),
                    format!(
                        "field `{ident}` has the alias \"{name}\" twice: \
                         `{ident}` is read at the first before the second, so the second reads nothing else"
                    ),
                ));
                // no-coverage:stop
            }
        }
    }

    refusal::all(refusals)
}
