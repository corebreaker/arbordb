//! [`refusal`]: a name at which the derive stores a vnode, or from which it loads one,
//! must be one that a path carries as one name.
//!
//! A path takes a name as it comes (`VPath::child_name`), but for `.` and `..`, which it takes for steps,
//! to the vnode itself and to its parent: a field stored at either would never load back.
//! The registry of indexes records the path of each column, and each of its aliases, as its text,
//! which ends a name at a `/`, reads `[` and `]` around a list index, and holds no empty name:
//! a column on a field stored at any such name would read back from the registry as another path, or as none.
//! So the runtime refuses each of them in the text of a path, and in an index that a table creates.

use std::fmt::Display;

use syn::{Error, LitStr};

/// The refusal of the name that `lit` holds, pointing at it, unless a path carries it as one name:
/// a name that is neither empty, nor `.` or `..`, and that holds no `/`, `[` or `]`.
/// `subject` says what the name is, as in "field `count` is stored at".
pub(crate) fn refusal(lit: &LitStr, subject: impl Display) -> Option<Error> {
    let name = lit.value();
    let carried = !matches!(name.as_str(), "" | "." | "..") && !name.contains(['/', '[', ']']);

    (!carried).then(|| {
        // no-coverage:start — attribute-validation error (invalid input never compiles)
        let reason = match name.as_str() {
            "" => "the text of a path holds no empty name",
            "." => "a path takes `.` for a step to the vnode itself",
            ".." => "a path takes `..` for a step to the parent vnode",
            _ if name.contains('/') => "the text of a path ends a name at a `/`",
            _ => "the text of a path reads `[` and `]` around a list index",
        };

        Error::new(
            lit.span(),
            format!("{subject} \"{name}\", which a path cannot carry as one name: {reason}"),
        )
    })
    // no-coverage:stop
}
