//! Two variants of an enum that store one tag, however each comes by it — its identifier, its `rename`,
//! or `rename_all` —, under every tagging that stores a tag: a value of the second would be read as the first.

use arbordb::AData;

/// Two variants renamed to one tag (#86).
#[derive(AData)]
enum Renamed {
    #[arbor(rename = "x")]
    A,
    #[arbor(rename = "x")]
    B,
}

/// A variant renamed to the identifier of another, whose payload it shares.
#[derive(AData)]
enum ToIdentifier {
    Meters(f64),
    #[arbor(rename = "Meters")]
    Feet(f64),
}

/// Two variants that `rename_all` turns into one tag (#86).
#[derive(AData)]
#[arbor(rename_all = "lowercase")]
enum Cased {
    Ab,
    AB,
}

/// A variant renamed to the tag that `rename_all` gives another.
#[derive(AData)]
#[arbor(rename_all = "snake_case")]
enum ToCased {
    InStock,
    #[arbor(rename = "in_stock")]
    Available,
}

/// A variant renamed to the tag of a raw identifier, which a variant stores without its `r#`.
#[derive(AData)]
#[allow(non_camel_case_types)]
enum Raw {
    r#type,
    #[arbor(rename = "type")]
    Kind,
}

/// Two internally tagged variants renamed to one tag, whose payloads differ (#86).
#[derive(AData)]
#[arbor(tag = "kind")]
enum Internal {
    #[arbor(rename = "shape")]
    Circle { radius: i64 },
    #[arbor(rename = "shape")]
    Square { side: i64 },
}

/// Two adjacently tagged variants renamed to one tag.
#[derive(AData)]
#[arbor(tag = "t", content = "c")]
enum Adjacent {
    #[arbor(rename = "n")]
    Int(i64),
    #[arbor(rename = "n")]
    Text(String),
}

/// Three variants under one tag: each after the first is reported, not the second alone.
#[derive(AData)]
enum Thrice {
    #[arbor(rename = "x")]
    A,
    #[arbor(rename = "x")]
    B,
    #[arbor(rename = "x")]
    C,
}

fn main() {}
