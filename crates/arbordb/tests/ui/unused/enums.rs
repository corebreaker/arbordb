//! The container attributes that an enum has no use for, as its tagging and its variants have it:
//! each is refused where it is written, all those of a type at once.

use arbordb::AData;

/// An enum whose payload `content` would store apart from a tag, where no `tag` names the field that holds it.
#[derive(AData)]
#[arbor(content = "body")]
enum Bodied {
    Count(i64),
}

/// An untagged enum that `tag` and `content` would tag, and whose tags `rename_all` would rename.
#[derive(AData)]
#[arbor(tag = "kind", content = "body", untagged, rename_all = "snake_case")]
enum Bare {
    WholeNumber(i64),
    FreeText(String),
}

/// An externally tagged enum whose `other` variant loads any tag that no other variant takes,
/// so that no value fails to match a variant: `expecting` would explain an error that never happens.
#[derive(AData)]
#[arbor(expecting = "a level")]
enum Level {
    Low,
    #[arbor(other)]
    Unknown,
}

/// An internally tagged enum whose `other` variant leaves `expecting` nothing to explain.
#[derive(AData)]
#[arbor(tag = "kind", expecting = "a shape")]
enum Shape {
    Circle { radius: f64 },
    #[arbor(other)]
    Unknown,
}

/// An adjacently tagged enum whose `other` variant leaves `expecting` nothing to explain.
#[derive(AData)]
#[arbor(tag = "t", content = "c", expecting = "a command")]
enum Command {
    #[arbor(other)]
    Unknown,
    Move(i64, i64),
}

/// An enum with two indexes, whose columns would name a field of its own.
#[derive(AData)]
#[arbor(index(name = "by_at", columns(at)))]
#[arbor(index(name = "by_user", columns(user), unique))]
enum Event {
    Login { at: i64, user: String },
}

fn main() {}
