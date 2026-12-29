//! The payload of an enum variant: none, the elements of a tuple variant, or the fields of a struct variant,
//! each with its `#[arbor(...)]` attributes parsed.

use syn::{Fields, Result as SynResult};

use super::{
    element::{elements, Element},
    tagging::Tagging,
};

use crate::fields::{variant_fields, Field};

/// The payload of a variant, with the `#[arbor(...)]` attributes of its elements or fields parsed.
pub(super) enum Shape<'a> {
    /// A unit variant: no payload.
    Unit,
    /// A tuple variant, whose elements are stored at their positions: a newtype variant (one element) stores it
    /// as its payload, any other a list of them; internal tagging keys each by its position, beside the tag.
    Tuple(Vec<Element<'a>>),
    /// A struct variant, whose fields are stored at their names in the object of its payload.
    Named(Vec<Field<'a>>),
}

impl<'a> Shape<'a> {
    /// Parses the payload of a variant whose fields are `fields`, in an enum tagged by `tagging`.
    pub(super) fn parse(fields: &'a Fields, tagging: Tagging) -> SynResult<Self> {
        match fields {
            Fields::Unit => Ok(Self::Unit),
            Fields::Unnamed(unnamed) => Ok(Self::Tuple(elements(unnamed, tagging)?)),
            Fields::Named(named) => Ok(Self::Named(variant_fields(named)?)),
        }
    }
}
