//! The parsed `#[arbor(index(...))]` declaration.

use crate::{
    attr::keys::Keys,
    index::{column_spec::ColumnSpec, item::Item},
};

use syn::{parse::ParseStream, punctuated::Punctuated, Error, LitStr, Token, Result as SynResult};

/// A parsed `index(name = "...", columns(...), unique)` declaration.
pub(crate) struct IndexAttr {
    /// The index name (`name = "..."`).
    name:               LitStr,
    /// The sort-key columns, in declared order, each on a field of its own
    /// (`indexed_impl` refuses one that names the field of an earlier one).
    columns:            Vec<ColumnSpec>,
    /// Whether the index is declared `unique`.
    unique:             bool,
    /// Whether the index is declared `unique(nulls-not-distinct)`: a column tuple
    /// holding a `Null` then collides like any other.
    nulls_not_distinct: bool,
}

impl IndexAttr {
    /// Parses the body of an `index(...)` item — `input` is the parenthesized
    /// content (`name = "x", columns(a), unique`).
    /// It takes each key once, every column in one `columns(...)`:
    /// one given twice is refused, pointing at the second ([`Keys`]).
    pub(crate) fn from_body(input: ParseStream) -> SynResult<Self> {
        let span = input.span();
        let items = Punctuated::<Item, Token![,]>::parse_terminated(input)?;

        let mut keys = Keys::new("`index(...)`", &[]);
        let mut name = None;
        let mut columns = None;
        let mut unique = false;
        let mut nulls_not_distinct = false;

        for item in items {
            keys.give(item.key())?;

            match item {
                Item::Name {
                    value,
                    ..
                } => name = Some(value),
                Item::Columns {
                    value,
                    ..
                } => columns = Some(value),
                Item::Unique {
                    nulls_not_distinct: value,
                    ..
                } => {
                    unique = true;
                    nulls_not_distinct = value;
                }
            }
        }

        let name = name.ok_or_else(|| Error::new(span, "index requires `name = \"...\"`"))?;
        let columns = columns.ok_or_else(|| Error::new(span, "index requires `columns(...)`"))?;

        if columns.is_empty() {
            // no-coverage:start — attribute-validation error (invalid input never compiles)
            return Err(Error::new(span, "index requires at least one column"));
            // no-coverage:stop
        }

        Ok(IndexAttr {
            name,
            columns,
            unique,
            nulls_not_distinct,
        })
    }

    /// The index name.
    pub(crate) fn name(&self) -> &LitStr {
        &self.name
    }

    /// The index columns, in priority order.
    pub(crate) fn columns(&self) -> &Vec<ColumnSpec> {
        &self.columns
    }

    /// Whether the index is unique.
    pub(crate) fn unique(&self) -> bool {
        self.unique
    }

    /// Whether the unique index compares `Null`s as equal
    /// (`unique(nulls-not-distinct)`).
    pub(crate) fn nulls_not_distinct(&self) -> bool {
        self.nulls_not_distinct
    }
}
