//! A field with an alias at the name at which another field of its object is stored,
//! where one of the two is a field of a struct flattened beside the other, at any depth, on either side:
//! where the field is missing, it would load the value of the other.

use arbordb::AData;

/// A struct with a field `count`, which others flatten.
#[derive(AData)]
struct Counted {
    count: i64,
}

/// A struct with a field `total`, which loads from the alias `count` where it is missing, and which others flatten.
#[derive(AData)]
struct Totaled {
    #[arbor(alias = "count", skip_store_if = "Option::is_none", default)]
    total: Option<i64>,
}

/// A field with an alias at the name of a field of the struct it flattens.
#[derive(AData)]
struct AliasOwn {
    #[arbor(alias = "count", skip_store_if = "Option::is_none", default)]
    total: Option<i64>,
    #[arbor(flatten)]
    inner: Counted,
}

/// A field at the name of an alias of a field of the struct it flattens.
#[derive(AData)]
struct AliasFlattened {
    count: i64,
    #[arbor(flatten)]
    inner: Totaled,
}

/// Two flattened structs: a field of the first has an alias at the name of a field of the second.
#[derive(AData)]
struct EarlierReads {
    #[arbor(flatten)]
    totaled: Totaled,
    #[arbor(flatten)]
    counted: Counted,
}

/// Two flattened structs: a field of the second has an alias at the name of a field of the first.
#[derive(AData)]
struct LaterReads {
    #[arbor(flatten)]
    counted: Counted,
    #[arbor(flatten)]
    totaled: Totaled,
}

/// A struct that flattens a `Counted` beside a field of its own.
#[derive(AData)]
struct Ledger {
    name:    String,
    #[arbor(flatten)]
    counted: Counted,
}

/// A struct that flattens a `Totaled` beside a field of its own.
#[derive(AData)]
struct Summary {
    label:   String,
    #[arbor(flatten)]
    totaled: Totaled,
}

/// An alias at the name of a field of the struct that its flattened struct flattens in turn.
#[derive(AData)]
struct DeepOwn {
    #[arbor(alias = "count")]
    total:  i64,
    #[arbor(flatten)]
    ledger: Ledger,
}

/// A field at the name of an alias of a field of the struct that its flattened struct flattens in turn.
#[derive(AData)]
struct DeepFlattened {
    count:   i64,
    #[arbor(flatten)]
    summary: Summary,
}

/// Two flattened structs, which hold the alias and the field through the structs they flatten in turn.
#[derive(AData)]
struct DeepBoth {
    #[arbor(flatten)]
    summary: Summary,
    #[arbor(flatten)]
    ledger:  Ledger,
}

/// A struct that flattens an `AliasOwn`, refused where it is defined, beside a field named apart from it:
/// it adds no error of its own.
#[derive(AData)]
struct Wrapping {
    name:      String,
    #[arbor(flatten)]
    alias_own: AliasOwn,
}

fn main() {}
