//! Codegen for the `AIndexed` impl from the `#[arbor(index(...))]` attributes.

use proc_macro2::TokenStream;
use quote::quote;
use syn::{ext::IdentExt, Error, Ident, Result as SynResult};

use crate::{
    fields::Field,
    flatten::flattened_types,
    generics::Generics,
    index::{column_spec::ColumnSpec, IndexAttr},
    refusal::{self, refused_unless},
};

/// Generates `impl AIndexed for #name`, turning each `index(...)` declaration into
/// an `IndexDef` scoped to the caller-supplied `pattern`. A struct with no index
/// declarations still gets an impl returning an empty list.
/// Each index takes a name of its own, since a table registers one index per name ([`distinct_names`]).
/// Each column reads the field it names at the name at which the struct stores it,
/// else at the first of the aliases present from which the field loads, as `load` reads it.
/// It names a field of the struct, or one that a struct on the way holds (`order.id`),
/// where it reads each field on the way so too: `IndexColumn::of_field` finds the paths of them all,
/// by what each struct tells of its own fields (`stored`).
/// So its first field must be one that the struct stores ([`check_columns`]),
/// and each other one, a field that the struct in the one before it stores,
/// down to one whose type may be stored as a scalar other than `Null` ([`column_checks`]);
/// no other column of its index names the same field ([`distinct_columns`]).
/// It never reads the default of a field: a value that misses it, at its name and at each alias,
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

    let impl_generics = generics.adata_impl();
    let ty_generics = generics.adata_ty();

    // How the struct stores its values, by which each column is checked, and then finds the field that it names:
    // the impl holds wherever that of `AData` does, which tells it.
    let stored = quote! { <#name #ty_generics as ::arbordb::data::AData>::STORED };
    let where_clause = generics.adata_where_flattening(flattened_types(fields));
    let checks = column_checks(&stored, indexes);
    let constants = check_constants(&checks, generics);
    let checked = columns_checked(&checks, generics);

    let defs = indexes.iter().map(|index| {
        let index_name = index.name();
        let unique = index.unique();
        let columns = index.columns().iter().map(|column| {
            let names = column.names();
            let direction = if column.descending() {
                quote! { ::arbordb::index::Direction::Desc }
            } else {
                quote! { ::arbordb::index::Direction::Asc }
            };

            quote! { ::arbordb::index::IndexColumn::of_field(#stored, &[#(#names),*], #direction) }
        });

        let def = quote! {
            ::arbordb::index::IndexDef::new(
                ::std::borrow::ToOwned::to_owned(#index_name),
                ::std::borrow::ToOwned::to_owned(__pattern),
                ::std::vec![ #(#columns),* ],
                #unique,
            )
        };

        if index.nulls_not_distinct() {
            quote! { ::arbordb::index::IndexDef::with_nulls(#def, ::arbordb::index::Nulls::NotDistinct) }
        } else {
            def
        }
    });

    Ok(quote! {
        #[automatically_derived]
        impl #impl_generics ::arbordb::index::AIndexed for #name #ty_generics #where_clause {
            fn index_defs(__pattern: &::core::primitive::str) -> ::std::vec::Vec<::arbordb::index::IndexDef> {
                #checked
                ::std::vec![ #(#defs),* ]
            }
        }

        #constants
    })
}

/// The assertions that refuse the columns of `indexes`, those of each column together, each pointing at the field
/// that it refuses. `stored`, an expression of type `Stored`, tells how the struct that declares them stores its
/// values.
///
/// A field that a column goes through must hold a derived struct or a range, the only types whose fields are known
/// (`stored`), or an option of one, or a type stored as one, as a `Box` of one is, but for a second such type
/// in one column: a list, a map, an enum, a scalar, a type whose impl is written by hand,
/// or a field that a function of the user's own stores (`store_with`, `with`), tells none.
/// It must store the next field of the column.
///
/// The last field must have a type that may be stored as a scalar other than `Null`.
/// A struct, a list, a map and an `Option` of one of them never are, nor is an enum,
/// but an untagged one whose newtype variant may store its element as a scalar,
/// since any other stores an object, or a `Null` leaf, whatever its variant, a unit one included:
/// the index would read `Null` for every entity, whatever the value of the field.
/// A field that a function of the user's own stores is taken there, since it may be stored as anything.
///
/// They are held in constants, which the compiler evaluates once it knows the type of each field
/// ([`check_constants`], [`columns_checked`]).
fn column_checks(stored: &TokenStream, indexes: &[IndexAttr]) -> Vec<TokenStream> {
    let columns = indexes.iter().flat_map(IndexAttr::columns);

    columns.map(|column| path_checks(stored, column)).collect()
}

/// The assertions that refuse `column` ([`column_checks`]), from its first field to its last one:
/// the first that fails alone is reported, since those after it ask about what it did not find.
fn path_checks(stored: &TokenStream, column: &ColumnSpec) -> TokenStream {
    let (path, names, text) = (column.path(), column.names(), column.text());
    let mut checks = TokenStream::new();

    for (position, field) in path.iter().enumerate().skip(1) {
        let holder = column.text_of(position);
        let (above, down_to_it) = (&names[..position], &names[..=position]);

        checks.extend(refused_unless(
            &quote! { ::arbordb::data::Stored::is_struct_at(#stored, &[#(#above),*]) },
            path[position - 1].span(),
            &format!(
                "index column `{text}` goes through `{holder}`, of which the derive knows no field: \
                 it knows those of a derived struct or of a range, of an option of one, \
                 and, once in a column, of a type stored as one (`into`) or of a pointer to one (`Box`)"
            ),
        ));

        checks.extend(refused_unless(
            &quote! { ::arbordb::data::Stored::is_stored_at(#stored, &[#(#down_to_it),*]) },
            field.span(),
            &format!("index column `{text}`: the struct that `{holder}` holds stores no field `{field}`"),
        ));
    }

    let last = path.last().expect("a path has a field at least");
    checks.extend(refused_unless(
        &quote! { ::arbordb::data::Stored::may_be_scalar_at(#stored, &[#(#names),*]) },
        last.span(),
        &format!(
            "index column `{text}` names a field whose type is never stored as a scalar other than `Null`: \
             the index would hold every entity under `Null`"
        ),
    ));

    checks
}

/// The constants that hold `checks`, the assertions of [`column_checks`], one for those of each column,
/// so that each refused column is reported, where a constant that held them all would stop at the first.
/// A struct that is not generic has them in free constants, evaluated at once, `cargo check` included.
/// A constant outside the impls cannot name the types of a generic struct's fields:
/// such a struct has none, and its `index_defs` evaluates the assertions instead ([`columns_checked`]).
fn check_constants(checks: &[TokenStream], generics: &Generics) -> TokenStream {
    if generics.is_generic() {
        return quote! {};
    }

    quote! {
        #(
            const _: () = {
                #checks
            };
        )*
    }
}

/// The statements that have the `index_defs` of a generic struct evaluate `checks` ([`column_checks`]),
/// in one inline constant for those of each column, once its type parameters are known:
/// a refused column then fails `cargo build` where a table takes the indexes of the struct with those parameters,
/// through `create_indexes`, `ensure_indexes` or `delete_indexes`,
/// but not `cargo check`, which evaluates no constant of a generic item.
/// Nothing for a struct that is not generic, whose assertions are free constants ([`check_constants`]).
fn columns_checked(checks: &[TokenStream], generics: &Generics) -> TokenStream {
    if !generics.is_generic() {
        return quote! {};
    }

    quote! {
        #(
            const {
                #checks
            }
        )*
    }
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

/// Refuses each column of `indexes` whose first field is none of the struct `name`, or one it does not store,
/// all of them at once, each pointing at that field.
/// No vnode stands at the name of a field that `skip` or `skip_store` never stores,
/// nor at that of a flattened one, whose fields are stored in the object of the struct:
/// an index on either would hold every entity under `Null`, whatever the value of the field.
/// A column may go through a flattened field, to one of the fields that the object of the struct so holds.
/// A field that `skip_store_if` may skip is stored at its name otherwise, and reads as `Null` where it is not,
/// as an `Option` does where it holds `None`, though it loads with its default there.
fn check_columns(name: &Ident, fields: &[Field], indexes: &[IndexAttr]) -> SynResult<()> {
    let mut refusals = Vec::new();

    for column in indexes.iter().flat_map(IndexAttr::columns) {
        let (col, text) = (column.field(), column.text());

        let Some(field) = column_field(fields, column) else {
            // no-coverage:start — attribute-validation error (invalid input never compiles)
            let unknown = if column.goes_on() {
                format!("goes through `{col}`, which is not a field of `{name}`")
            } else {
                format!("is not a field of `{name}`")
            };

            refusals.push(Error::new(col.span(), format!("index column `{text}` {unknown}")));

            continue;
            // no-coverage:stop
        };

        let holds_the_next = column.goes_on() && field.attrs().is_flatten();
        if !field.has_own_vnode() && !holds_the_next {
            // no-coverage:start — attribute-validation error (invalid input never compiles)
            let named = if column.goes_on() { "goes through" } else { "names" };
            let unstored = match field.attrs().left_out_by() {
                Some(attr) => format!("a field that `{attr}` never stores"),
                None => format!("a flattened field, stored in the object of `{name}` rather than at its name"),
            };

            refusals.push(Error::new(
                col.span(),
                format!("index column `{text}` {named} {unstored}: the index would hold every entity under `Null`"),
            ));
            // no-coverage:stop
        }
    }

    refusal::all(refusals)
}

/// Refuses each column of `indexes` that names the field of an earlier column of its index, whatever their directions,
/// all of them at once, each pointing at the whole path of the column.
/// The entries that such a column compares already share the value of its field, which an earlier one compares:
/// it would order nothing, and only key each entry by that value again.
/// It is most likely a slip, for a column on another field, which the index would then lack:
/// a unique index would constrain the fields of its other columns alone.
/// A field compares by its identifier, a raw one with or without its `r#`, as [`column_field`] finds it,
/// and so does each of those that a column goes through:
/// two columns that go through one field name two fields of the struct that it holds.
fn distinct_columns(indexes: &[IndexAttr]) -> SynResult<()> {
    let mut refusals = Vec::new();

    for index in indexes {
        let columns = index.columns();

        for (position, column) in columns.iter().enumerate() {
            let names = column.names();

            if columns[..position].iter().any(|first| first.names() == names) {
                // no-coverage:start — attribute-validation error (invalid input never compiles)
                refusals.push(Error::new_spanned(
                    column.path(),
                    format!(
                        "index column `{col}` is already a column of \"{index}\": an earlier one orders the entries \
                         by it, so this one would order nothing, and only key each entry by its value again",
                        col = column.text(),
                        index = index.name().value(),
                    ),
                ));
                // no-coverage:stop
            }
        }
    }

    refusal::all(refusals)
}

/// The field among `fields` that `column` names first by its identifier, a raw one with or without its `r#`.
fn column_field<'f, 'a>(fields: &'f [Field<'a>], column: &ColumnSpec) -> Option<&'f Field<'a>> {
    fields
        .iter()
        .find(|field| field.ident().unraw() == column.field().unraw())
}
