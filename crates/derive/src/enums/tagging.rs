//! [`Tagging`]: how an enum tells which of its variants a value holds.

/// How an enum tells which of its variants a value holds, as its representation has it
/// (`repr::EnumRepr`, which holds the names of the fields that carry the tag and the payload):
/// the table of attributes reads it as the shape of the enum, of its variants, and of the element of a newtype one.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Tagging {
    /// By the name of the one field of its object, which holds the payload: the tag (the default).
    External,
    /// By a field of its object that holds the tag, beside the payload (`tag`).
    Internal,
    /// By a field of its object that holds the tag, apart from the one that holds the payload (`tag`, `content`).
    Adjacent,
    /// By no tag: a load tries each variant, in declaration order, on the bare payload (`untagged`).
    Untagged,
}
