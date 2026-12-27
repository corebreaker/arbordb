//! A key given twice to a type, which takes each of its keys once, but `index(...)`:
//! the derive kept the last value alone, silently. Each key given again is refused where it is,
//! whether in one attribute or in another, whatever the values, a flag such as `untagged` included.
//! Each type has the conversions that its `from`, `into` or `try_from` name: only its repeated key fails to compile.

use arbordb::AData;

/// `rename_all` given twice in one attribute.
#[derive(AData)]
#[arbor(rename_all = "camelCase", rename_all = "snake_case")]
struct Casing {
    max_size: u32,
}

/// `tag` given in two attributes.
#[derive(AData)]
#[arbor(tag = "kind")]
#[arbor(tag = "type")]
enum Shape {
    Circle,
    Square,
}

/// `content` given twice, with one value.
#[derive(AData)]
#[arbor(tag = "kind", content = "body", content = "body")]
enum Message {
    Text(String),
}

/// `untagged` given twice: a flag, given once too.
#[derive(AData)]
#[arbor(untagged, untagged)]
enum Number {
    Whole(i64),
    Text(String),
}

/// `positional` given in two attributes, a flag too.
#[derive(AData)]
#[arbor(positional)]
#[arbor(positional)]
struct Point {
    x: i64,
    y: i64,
}

/// `expecting` given twice.
#[derive(AData)]
#[arbor(expecting = "a level", expecting = "a rank")]
enum Level {
    Low,
    High,
}

/// `bound` given in two attributes.
#[derive(AData)]
#[arbor(bound = "T: AData")]
#[arbor(bound = "T: AData + Clone")]
struct Wrapper<T> {
    inner: T,
}

/// `from` given twice: a type stored as another one takes it once too.
#[derive(AData, Clone)]
#[arbor(from = "i64", into = "i64", from = "i64")]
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

/// `into` given in two attributes.
#[derive(AData, Clone)]
#[arbor(from = "i64", into = "i64")]
#[arbor(into = "i64")]
struct Rank {
    position: i64,
}

impl From<i64> for Rank {
    fn from(position: i64) -> Self {
        Self {
            position,
        }
    }
}

impl From<Rank> for i64 {
    fn from(rank: Rank) -> Self {
        rank.position
    }
}

/// `try_from` given twice.
#[derive(AData, Clone)]
#[arbor(try_from = "i64", try_from = "i64", into = "i64")]
struct Grade {
    mark: i64,
}

impl TryFrom<i64> for Grade {
    type Error = String;

    fn try_from(mark: i64) -> Result<Self, String> {
        match mark {
            0..=20 => Ok(Self {
                mark,
            }),
            _ => Err(format!("no grade has the mark {mark}")),
        }
    }
}

impl From<Grade> for i64 {
    fn from(grade: Grade) -> Self {
        grade.mark
    }
}

fn main() {}
