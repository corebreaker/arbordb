//! [`Nulls`] — how a unique index compares column tuples that hold a `Null`.

/// How a unique index compares column tuples that hold a `Null`: a column that is
/// missing, holds `None`, or is not a scalar leaf.
///
/// Set it with [`IndexDef::with_nulls`](super::IndexDef::with_nulls), or with
/// `unique(nulls-not-distinct)` in `#[arbor(index(...))]`. A non-unique index never
/// compares tuples, so it is always [`Distinct`](Nulls::Distinct).
///
/// ArborDb 1.0.0 supports neither: a database that keeps a `Null` distinct in a
/// unique index, or registers one whose `Null`s are not distinct, records a feature
/// that release lacks, so it refuses to open the database (see the [module
/// docs](crate::index#uniqueness-and-null)).
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
#[non_exhaustive]
pub enum Nulls {
    /// `Null`s are distinct, as by default in SQL: a tuple holding a `Null` never
    /// collides, so any number of entities may leave a unique column unset.
    #[default]
    Distinct,
    /// `Null`s equal each other, as SQL's `NULLS NOT DISTINCT`: a tuple holding a
    /// `Null` collides with an equal tuple like any other, so at most one entity may
    /// hold it, as every unique index did in ArborDb 1.0.0.
    NotDistinct,
}
