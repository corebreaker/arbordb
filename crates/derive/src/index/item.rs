//! One comma-separated entry inside `index(...)`: `name = "..."`, `columns(...)`, or
//! `unique` / `unique(nulls-not-distinct)`.

use syn::{
    parse::{Parse, ParseStream},
    punctuated::Punctuated,
    token::Paren,
    Error,
    Ident,
    LitStr,
    Token,
    Result as SynResult,
};

use crate::index::{column_spec::ColumnSpec, kebab_word::KebabWord};

/// One item of an `index(...)` declaration, with its key as written, which an `index(...)` takes once.
pub(super) enum Item {
    /// `name = "..."`.
    Name {
        /// The key, as written: `name`.
        key:   Ident,
        /// The index name.
        value: LitStr,
    },
    /// `columns(a, b.c desc, …)`.
    Columns {
        /// The key, as written: `columns`.
        key:   Ident,
        /// The columns, in declared order.
        value: Vec<ColumnSpec>,
    },
    /// `unique`, or `unique(nulls-not-distinct)`.
    Unique {
        /// The key, as written: `unique`.
        key:                Ident,
        /// Whether `nulls-not-distinct` was given: a column tuple holding a `Null`
        /// then collides like any other.
        nulls_not_distinct: bool,
    },
}

impl Item {
    /// The key of the item, as written: `name`, `columns` or `unique`.
    pub(super) fn key(&self) -> &Ident {
        match self {
            Self::Name {
                key,
                ..
            }
            | Self::Columns {
                key,
                ..
            }
            | Self::Unique {
                key,
                ..
            } => key,
        }
    }
}

impl Parse for Item {
    fn parse(input: ParseStream) -> SynResult<Self> {
        let key = input.parse::<Ident>()?;

        match key.to_string().as_str() {
            "name" => {
                input.parse::<Token![=]>()?;

                Ok(Item::Name {
                    key,
                    value: input.parse()?,
                })
            }
            "columns" => {
                let inner;
                syn::parenthesized!(inner in input);

                let columns = Punctuated::<ColumnSpec, Token![,]>::parse_terminated(&inner)?;

                Ok(Item::Columns {
                    key,
                    value: columns.into_iter().collect(),
                })
            }
            "unique" => {
                if !input.peek(Paren) {
                    return Ok(Item::Unique {
                        key,
                        nulls_not_distinct: false,
                    });
                }

                let inner;
                syn::parenthesized!(inner in input);

                let option = inner.parse::<KebabWord>()?;
                if option.word() != "nulls-not-distinct" {
                    // no-coverage:start — attribute-validation error (invalid input never compiles)
                    return Err(Error::new_spanned(&option, "expected `nulls-not-distinct`"));
                    // no-coverage:stop
                }

                Ok(Item::Unique {
                    key,
                    nulls_not_distinct: true,
                })
            }
            // no-coverage:start — attribute-validation error (invalid input never compiles)
            _ => Err(Error::new(key.span(), "expected `name`, `columns`, or `unique`")),
            // no-coverage:stop
        }
    }
}
