//! [`text`]: the string that a definition gives to a key of `#[arbor(...)]`, as in `rename = "..."`.

use syn::{meta::ParseNestedMeta, LitStr, Result as SynResult};

/// The string literal that the key of `meta` holds, after its `=`.
pub(super) fn text(meta: &ParseNestedMeta) -> SynResult<LitStr> {
    meta.value()?.parse()
}
