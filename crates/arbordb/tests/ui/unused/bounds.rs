//! A `bound` that changes no bound of the impls: on a type with no generic parameter, whatever its shape,
//! or an empty one on a type with no type parameter, where the derive adds no bound for it to replace.

use std::marker::PhantomData;

use arbordb::AData;

/// A struct with no parameter, whose `bound` says what holds without it.
#[derive(AData)]
#[arbor(bound = "i64: Clone")]
struct Point {
    x: i64,
}

/// An enum with no parameter.
#[derive(AData)]
#[arbor(untagged, bound = "")]
enum Number {
    Int(i64),
    Real(f64),
}

/// A type with no parameter, stored as another one.
#[derive(AData, Clone)]
#[arbor(from = "i64", into = "i64", bound = "")]
struct Rank {
    rank: i64,
}

impl From<i64> for Rank {
    fn from(rank: i64) -> Self {
        Self {
            rank,
        }
    }
}

impl From<Rank> for i64 {
    fn from(rank: Rank) -> Self {
        rank.rank
    }
}

/// A struct with a lifetime alone, which the derive bounds by nothing.
#[derive(AData)]
#[arbor(bound = "")]
struct Marked<'a> {
    id: i64,
    #[arbor(skip)]
    of: PhantomData<&'a str>,
}

/// An enum with a constant alone, which the derive bounds by nothing.
#[derive(AData)]
#[arbor(bound = "")]
enum Block<const N: usize> {
    Size(i64),
}

fn main() {}
