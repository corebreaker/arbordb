//! The values that a definition gives to a key of `#[arbor(...)]`, each a string:
//! a [`text`], as in `rename = "..."`, or the [`path`] of a function or of a module, as in `default = "..."`.

use syn::{meta::ParseNestedMeta, token::PathSep, LitStr, Path, PathArguments, Result as SynResult};

/// The string literal that the key of `meta` holds, after its `=`.
pub(super) fn text(meta: &ParseNestedMeta) -> SynResult<LitStr> {
    meta.value()?.parse()
}

/// The path that the key of `meta` holds, in its string: that of a function, or of a module or a type that holds one.
/// The derive calls it in an expression, where a path takes a `::` before generic arguments (`Vec::<i64>::new`):
/// the path takes each one that the definition leaves out, as it may in the name of a type (`Vec<i64>::new`).
pub(super) fn path(meta: &ParseNestedMeta) -> SynResult<Path> {
    let mut path: Path = text(meta)?.parse()?;

    for segment in &mut path.segments {
        if let PathArguments::AngleBracketed(arguments) = &mut segment.arguments {
            arguments.colon2_token.get_or_insert(PathSep(arguments.lt_token.span));
        }
    }

    Ok(path)
}
