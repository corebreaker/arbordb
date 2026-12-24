//! `#[arbor(...)]` on a variant that has no use for it, as its payload and the tagging of its enum have it:
//! each is refused where it is written, all those of an enum at once.

use arbordb::AData;

/// A catch-all with aliases, at tags that no other variant takes: it loads from each of them without one.
#[derive(AData)]
enum Level {
    Low,
    #[arbor(other, alias = "unknown", alias = "none")]
    Unknown,
}

/// A catch-all with an element, whose value an unknown tag does not tell.
#[derive(AData)]
#[arbor(tag = "kind")]
enum Command {
    #[arbor(other)]
    Unknown(i64),
}

/// A catch-all with a field, renamed as any variant may be.
#[derive(AData)]
#[arbor(tag = "t", content = "c")]
enum Event {
    #[arbor(rename = "misc", other)]
    Unknown { at: i64 },
}

/// The variants of an untagged enum, which stores no tag to rename, to load from, or to catch.
#[derive(AData)]
#[arbor(untagged)]
enum Bare {
    #[arbor(rename = "int")]
    Whole(i64),
    #[arbor(alias = "text", alias = "str")]
    Text(String),
    #[arbor(other)]
    Nothing,
}

fn main() {}
