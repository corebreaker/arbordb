//! The typed data model: [`Scalar`] leaves, the [`AValue`] scalar-mapping trait,
//! the composite [`AData`] trait and its [`AFlatten`] marker for flattened fields,
//! the [`AMapKey`] trait of the keys of a map, the container adapters, the accessor types,
//! and the [`NodeEncoder`] that an `AData` may write its bytes into.

mod array;
mod attempts;
mod bytes;
mod clear;
mod definition;
mod document;
mod elements;
mod encode;
mod field_names;
mod flatten;
mod leaf;
mod lists;
mod loading;
mod map;
mod missing;
mod needs;
mod never;
mod nonzero;
mod opt;
mod parts;
mod paths;
mod pointers;
mod ranges;
mod refs;
mod scalar;
mod seq;
mod set;
mod standard;
mod stored;
mod tagged;
mod text;
mod tuple;
mod unit;
mod value;
mod wrappers;

// Big-number `AData` via a `Bytes` leaf, only when a type is as-data but not as-scalar.
#[cfg(any(
    all(not(feature = "bigint-as-scalar"), feature = "bigint-as-data"),
    all(not(feature = "bigfloat-as-scalar"), feature = "bigfloat-as-data"),
    all(not(feature = "rational-as-scalar"), feature = "rational-as-data"),
))]
mod bignum;

#[cfg(any(feature = "rational-as-scalar", feature = "rational-as-data"))]
pub mod rational;

pub(crate) use self::{
    encode::encode_data,
    needs::{Needs, NotedNeeds},
};

pub use crate::codec::NodeEncoder;

pub use self::{
    array::{Array, ArrayMut},
    attempts::Attempts,
    bytes::Bytes,
    definition::AData,
    document::{Document, DocumentMut},
    elements::{elements_at, elements_if_list, list_for},
    encode::{encode_built, encode_tag, encode_unit, encodes_as_stored},
    field_names::FieldNames,
    flatten::AFlatten,
    leaf::{Leaf, LeafMut},
    loading::Loading,
    map::{AMapKey, Map, MapMut},
    missing::{object_or_nothing, within_reach},
    opt::{Opt, OptMut},
    parts::{encode_parts, store_parts, Parts, Tell},
    ranges::{Interval, IntervalMut},
    refs::{AIdentifiable, AMut, ARef},
    scalar::Scalar,
    seq::{Seq, SeqMut},
    set::{Set, SetMut},
    stored::{Stored, StoredField},
    tagged::{Tagged, TaggedMut},
    tuple::{Tuple, TupleMut},
    value::AValue,
};
