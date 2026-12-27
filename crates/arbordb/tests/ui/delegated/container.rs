//! The container attributes that describe how a type is stored itself, or indexed, on a type stored as another one,
//! which the other type, stored and loaded in its place, leaves without effect: each is refused where it is written.
//! Each type has the conversions that its `from`, `into` or `try_from` name: only its attributes fail to compile.

use arbordb::AData;

/// A struct whose fields `rename_all` would rename, `index` would index, and `positional` would store in a list.
#[derive(AData, Clone)]
#[arbor(from = "i64", into = "i64", rename_all = "camelCase")]
#[arbor(index(name = "by_total", columns(total)))]
#[arbor(positional)]
struct Score {
    total: i64,
}

impl From<i64> for Score {
    fn from(total: i64) -> Self {
        Self {
            total,
        }
    }
}

impl From<Score> for i64 {
    fn from(score: Score) -> Self {
        score.total
    }
}

/// An enum whose variants `tag` and `content` would tag, and whose load `expecting` would explain.
#[derive(AData, Clone)]
#[arbor(try_from = "i64", into = "i64")]
#[arbor(tag = "kind", content = "body", expecting = "a level")]
enum Level {
    Low,
    High,
}

impl TryFrom<i64> for Level {
    type Error = String;

    fn try_from(rank: i64) -> Result<Self, String> {
        match rank {
            0 => Ok(Self::Low),
            1 => Ok(Self::High),
            _ => Err(format!("no level has the rank {rank}")),
        }
    }
}

impl From<Level> for i64 {
    fn from(level: Level) -> Self {
        level as i64
    }
}

/// An enum that `untagged` would store bare, beside a `bound`, which still applies.
#[derive(AData, Clone)]
#[arbor(from = "Option<T>", into = "Option<T>", untagged, bound = "T: AData + Clone")]
enum Maybe<T> {
    Nothing,
    Just(T),
}

impl<T> From<Option<T>> for Maybe<T> {
    fn from(option: Option<T>) -> Self {
        option.map_or(Self::Nothing, Self::Just)
    }
}

impl<T> From<Maybe<T>> for Option<T> {
    fn from(maybe: Maybe<T>) -> Self {
        match maybe {
            Maybe::Nothing => None,
            Maybe::Just(value) => Some(value),
        }
    }
}

fn main() {}
