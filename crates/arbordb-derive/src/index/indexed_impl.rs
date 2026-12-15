//! Codegen for the `AIndexed` impl from the `#[arbor(index(...))]` attributes.

use crate::{
    fields::Field,
    generics::Generics,
    index::{column_spec::ColumnSpec, IndexAttr},
    refusal,
};
use proc_macro2::TokenStream;
use quote::quote;
use syn::{ext::IdentExt, Error, Ident, Result as SynResult};

/// Generates `impl AIndexed for #name`, turning each `index(...)` declaration into
/// an `IndexDef` scoped to the caller-supplied `pattern`. A struct with no index
/// declarations still gets an impl returning an empty list.
/// Each index takes a name of its own, since a table registers one index per name ([`distinct_names`]).
/// Each column reads the field it names at the name at which the struct stores it,
/// else at the first of the aliases present from which the field loads, as `load` reads it:
/// so it must name a field that the struct stores at its name ([`check_columns`]),
/// and one that no other column of its index names ([`distinct_columns`]).
/// It never reads the field's default: a value that misses the field, at its name and at each alias,
/// loads with the default but is indexed under `Null`, so that a unique index whose `Null`s are distinct
/// holds any number of such values.
pub(crate) fn indexed_impl(
    name: &Ident,
    fields: &[Field],
    indexes: &[IndexAttr],
    generics: &Generics,
) -> SynResult<TokenStream> {
    distinct_names(name, indexes)?;
    check_columns(name, fields, indexes)?;
    distinct_columns(indexes)?;

    let defs = indexes.iter().map(|index| {
        let index_name = index.name();
        let unique = index.unique();
        let nulls = index
            .nulls_not_distinct()
            .then(|| quote! { .with_nulls(::arbordb::index::Nulls::NotDistinct) });
        let columns = index.columns().iter().map(|column| {
            // The column path uses the field's STORED vnode name (rename-aware),
            // and its aliases those from which the field loads, in their order.
            let field = column_field(fields, column).expect("column validated above");
            let stored = field.name();
            let aliases = field.load_aliases();

            let path = quote! { ::arbordb::path::VPath::root().child_name(#stored) };
            let column = if column.descending() {
                quote! { ::arbordb::index::IndexColumn::desc(#path) }
            } else {
                quote! { ::arbordb::index::IndexColumn::asc(#path) }
            };

            quote! {
                #column #(.with_alias(::arbordb::path::VPath::root().child_name(#aliases)))*
            }
        });

        quote! {
            ::arbordb::index::IndexDef::new(
                ::std::string::String::from(#index_name),
                ::std::string::String::from(pattern),
                ::std::vec![ #(#columns),* ],
                #unique,
            )
            #nulls
        }
    });

    let impl_generics = generics.adata_impl();
    let ty_generics = generics.adata_ty();
    let where_clause = generics.adata_where();

    Ok(quote! {
        #[automatically_derived]
        impl #impl_generics ::arbordb::index::AIndexed for #name #ty_generics #where_clause {
            fn index_defs(pattern: &str) -> ::std::vec::Vec<::arbordb::index::IndexDef> {
                ::std::vec![ #(#defs),* ]
            }
        }
    })
}

/// Refuses each of `indexes` named as an earlier one is, whatever their definitions, all of them at once,
/// each pointing at its name: a table registers one index per name.
/// Of two indexes of the struct `name` under one name,
/// `create_indexes` would refuse the second one, and so register neither,
/// and `ensure_indexes` would take the first one for the second, and leave the second unregistered, unique or not.
fn distinct_names(name: &Ident, indexes: &[IndexAttr]) -> SynResult<()> {
    let mut refusals = Vec::new();

    for (position, index) in indexes.iter().enumerate() {
        let declared = index.name().value();

        if indexes[..position].iter().any(|first| first.name().value() == declared) {
            // no-coverage:start — attribute-validation error (invalid input never compiles)
            refusals.push(Error::new(
                index.name().span(),
                format!(
                    "index \"{declared}\" is already declared on `{name}`: a table registers one index per name, \
                     so this one would never be registered"
                ),
            ));
            // no-coverage:stop
        }
    }

    refusal::all(refusals)
}

/// Refuses each column of `indexes` that names no field of the struct `name`, or a field it does not store at its name,
/// all of them at once, each pointing at the column.
/// No vnode stands at the name of a field that `skip` or `skip_store` never stores,
/// nor at that of a flattened one, whose fields are stored in the object of the struct:
/// an index on either would hold every entity under `Null`, whatever the value of the field.
/// A field that `skip_store_if` may skip is stored at its name otherwise, and reads as `Null` where it is not,
/// as an `Option` does where it holds `None`, though it loads with its default there.
fn check_columns(name: &Ident, fields: &[Field], indexes: &[IndexAttr]) -> SynResult<()> {
    let mut refusals = Vec::new();

    for column in indexes.iter().flat_map(IndexAttr::columns) {
        let col = column.field();

        let Some(field) = column_field(fields, column) else {
            // no-coverage:start — attribute-validation error (invalid input never compiles)
            refusals.push(Error::new(
                col.span(),
                format!("index column `{col}` is not a field of `{name}`"),
            ));

            continue;
            // no-coverage:stop
        };

        if !field.is_stored_at_name() {
            // no-coverage:start — attribute-validation error (invalid input never compiles)
            let unstored = match field.attrs().left_out_by() {
                Some(attr) => format!("a field that `{attr}` never stores"),
                None => format!("a flattened field, stored in the object of `{name}` rather than at its name"),
            };

            refusals.push(Error::new(
                col.span(),
                format!("index column `{col}` names {unstored}: the index would hold every entity under `Null`"),
            ));
            // no-coverage:stop
        }
    }

    refusal::all(refusals)
}

/// Refuses each column of `indexes` that names the field of an earlier column of its index, whatever their directions,
/// all of them at once, each pointing at the column.
/// The entries that such a column compares already share the value of its field, which an earlier one compares:
/// it would order nothing, and only key each entry by that value again.
/// It is most likely a slip, for a column on another field, which the index would then lack:
/// a unique index would constrain the fields of its other columns alone.
/// A field compares by its identifier, a raw one with or without its `r#`, as [`column_field`] finds it.
fn distinct_columns(indexes: &[IndexAttr]) -> SynResult<()> {
    let mut refusals = Vec::new();

    for index in indexes {
        let columns = index.columns();

        for (position, column) in columns.iter().enumerate() {
            let col = column.field();
            let field = col.unraw();

            if columns[..position].iter().any(|first| first.field().unraw() == field) {
                // no-coverage:start — attribute-validation error (invalid input never compiles)
                refusals.push(Error::new(
                    col.span(),
                    format!(
                        "index column `{col}` is already a column of \"{index}\": an earlier one orders the entries \
                         by it, so this one would order nothing, and only key each entry by its value again",
                        index = index.name().value(),
                    ),
                ));
                // no-coverage:stop
            }
        }
    }

    refusal::all(refusals)
}

/// The field among `fields` that `column` names by its identifier, a raw one with or without its `r#`.
fn column_field<'f, 'a>(fields: &'f [Field<'a>], column: &ColumnSpec) -> Option<&'f Field<'a>> {
    fields
        .iter()
        .find(|field| field.ident().unraw() == column.field().unraw())
}
