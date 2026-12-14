//! The names at which a derived enum stores a vnode, which a path cannot carry as one name:
//! the `tag` of an internally or adjacently tagged enum, its `content`,
//! and under external tagging, the tag of each variant, and each of its aliases.
//! Each is refused where it is written, all of them at once.

use arbordb::AData;

/// An internally tagged enum whose tag would be stored at the object of the enum itself.
#[derive(AData)]
#[arbor(tag = ".")]
enum Internal {
    Point { x: i64 },
}

/// An adjacently tagged enum whose tag and content would be stored at names that a path cannot carry.
#[derive(AData)]
#[arbor(tag = "", content = "..")]
enum Adjacent {
    Count(i64),
}

/// An externally tagged enum, which stores each variant at the name of its tag, and loads it from an alias.
#[derive(AData)]
enum External {
    #[arbor(rename = "..")]
    Up(i64),
    #[arbor(rename = "a/b", alias = "[0]")]
    Slashed(i64),
    #[arbor(alias = ".")]
    Here { x: i64 },
    #[arbor(rename = "end]")]
    Unit,
}

fn main() {}
