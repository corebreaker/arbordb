//! One comma-separated entry inside `index(...)`: `name = "..."`, `columns(...)`, or
//! `unique` / `unique(nulls-not-distinct)`.

use crate::index::{column_spec::ColumnSpec, kebab_word::KebabWord};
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

/// One item of an `index(...)` declaration.
pub(super) enum Item {
    /// `name = "..."`.
    Name(LitStr),
    /// `columns(a, b desc, …)`.
    Columns(Vec<ColumnSpec>),
    /// `unique`, or `unique(nulls-not-distinct)`.
    Unique {
        /// Whether `nulls-not-distinct` was given: a column tuple holding a `Null`
        /// then collides like any other.
        nulls_not_distinct: bool,
    },
}

impl Parse for Item {
    fn parse(input: ParseStream) -> SynResult<Self> {
        let key = input.parse::<Ident>()?;

        match key.to_string().as_str() {
            "name" => {
                input.parse::<Token![=]>()?;

                Ok(Item::Name(input.parse()?))
            }
            "columns" => {
                let inner;
                syn::parenthesized!(inner in input);

                let columns = Punctuated::<ColumnSpec, Token![,]>::parse_terminated(&inner)?;

                Ok(Item::Columns(columns.into_iter().collect()))
            }
            "unique" => {
                if !input.peek(Paren) {
                    return Ok(Item::Unique {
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
                    nulls_not_distinct: true,
                })
            }
            // no-coverage:start — attribute-validation error (invalid input never compiles)
            _ => Err(Error::new(key.span(), "expected `name`, `columns`, or `unique`")),
            // no-coverage:stop
        }
    }
}
