//! One column entry inside `columns(...)`: a field, or the path of one through those that hold it (`order.id`),
//! plus an optional direction.

use syn::{
    ext::IdentExt,
    parse::{Parse, ParseStream},
    punctuated::Punctuated,
    Error,
    Ident,
    Result as SynResult,
    Token,
};

/// A column of an `index(...)`: the identifiers of the fields that lead to the one it indexes,
/// and its `asc` (default) / `desc`.
pub(crate) struct ColumnSpec {
    /// The identifier of a field of the struct that declares the index,
    /// then that of a field of the struct that it holds, and so on, down to the field that this column indexes.
    path:       Punctuated<Ident, Token![.]>,
    /// Whether the column sorts descending (`desc`).
    descending: bool,
}

impl ColumnSpec {
    /// The first field of the path, one of the struct that declares the index:
    /// the one that this column indexes, unless it [`goes_on`](Self::goes_on).
    pub(crate) fn field(&self) -> &Ident {
        self.path.first().expect("a path has a field at least")
    }

    /// Whether this column indexes a field of the struct that [`field`](Self::field) holds, or one further down.
    pub(crate) fn goes_on(&self) -> bool {
        self.path.len() > 1
    }

    /// The path as written, one field at least, for a refusal to point at a field of it, or at the whole.
    pub(crate) fn path(&self) -> &Punctuated<Ident, Token![.]> {
        &self.path
    }

    /// The names of the fields of the path, a raw identifier without its `r#`:
    /// two columns with the same ones index one field.
    pub(crate) fn names(&self) -> Vec<String> {
        self.path.iter().map(|ident| ident.unraw().to_string()).collect()
    }

    /// The path as written, whole, for a refusal to quote (see [`text_of`](Self::text_of)).
    pub(crate) fn text(&self) -> String {
        self.text_of(self.path.len())
    }

    /// The first `count` fields of the path, as written, for a refusal to quote:
    /// a raw identifier keeps its `r#`, as in every refusal of the derive, since the error points at that text.
    /// It goes without it in [`names`](Self::names), which tells the fields themselves.
    pub(crate) fn text_of(&self, count: usize) -> String {
        let idents: Vec<String> = self.path.iter().take(count).map(Ident::to_string).collect();

        idents.join(".")
    }

    /// Whether the column sorts descending.
    pub(crate) fn descending(&self) -> bool {
        self.descending
    }
}

impl Parse for ColumnSpec {
    fn parse(input: ParseStream) -> SynResult<Self> {
        let path = Punctuated::parse_separated_nonempty(input)?;

        let descending = if input.peek(Ident) {
            let direction = input.parse::<Ident>()?;

            match direction.to_string().as_str() {
                "asc" => false,
                "desc" => true,
                // no-coverage:start — attribute-validation error (invalid input never compiles)
                _ => return Err(Error::new(direction.span(), "expected `asc` or `desc`")),
                // no-coverage:stop
            }
        } else {
            false
        };

        Ok(ColumnSpec {
            path,
            descending,
        })
    }
}
