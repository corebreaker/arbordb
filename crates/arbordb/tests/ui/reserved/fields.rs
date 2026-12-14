//! Fields renamed, or aliased, to a name that a path cannot carry as one name:
//! `.` and `..`, which a path takes for steps, to the object that holds the field and to its parent,
//! the empty name, and a name holding a `/`, a `[` or a `]`, which the text of a path reads as no name, as two names,
//! or as a list index, as the registry of indexes reads a column back.
//! Each is refused where it is written, all of them at once.

use arbordb::AData;

/// A field renamed to each name that a path cannot carry as one name.
#[derive(AData)]
struct Renamed {
    #[arbor(rename = "")]
    blank:   i64,
    #[arbor(rename = ".")]
    here:    i64,
    #[arbor(rename = "..")]
    up:      i64,
    #[arbor(rename = "size/bytes")]
    slashed: i64,
    #[arbor(rename = "tags[0]")]
    indexed: i64,
    #[arbor(rename = "size]")]
    closed:  i64,
}

/// A field with an alias at each of those names, from which it would load where it is missing at its name.
#[derive(AData)]
struct Aliased {
    #[arbor(alias = "", alias = ".", alias = "..")]
    total: i64,
    #[arbor(alias = "sum/x", alias = "sums[1]", alias = "sum]", default)]
    count: i64,
}

/// A field of a struct variant takes the check of a field of a struct, whatever the representation.
#[derive(AData)]
#[arbor(tag = "kind")]
enum Entry {
    Note {
        #[arbor(rename = "..")]
        title: String,
        #[arbor(alias = "body/text")]
        body:  String,
    },
}

fn main() {}
