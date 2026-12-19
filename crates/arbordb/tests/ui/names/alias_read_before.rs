//! A field with an alias at a name that it reads before the alias, however that name comes:
//! the name at which the field is stored, or an alias given to it before.
//! The alias is tried only where nothing stands at that name, so it reads nothing else.

use arbordb::AData;

/// An alias at the identifier of the field, at which it is stored, after an alias that reads another name (#123).
#[derive(AData)]
struct Tally {
    #[arbor(alias = "sum", alias = "total", skip_store_if = "Option::is_none", default)]
    total: Option<i64>,
}

/// An alias at the name to which the field is renamed.
#[derive(AData)]
struct Renamed {
    #[arbor(rename = "n", alias = "n")]
    count: i64,
}

/// An alias at the name that `rename_all` gives the field, beside an alias at the identifier of a field,
/// which `rename_all` stores at another name, and which loads from there.
#[derive(AData)]
#[arbor(rename_all = "camelCase")]
struct Contact {
    #[arbor(alias = "userName")]
    user_name: String,
    #[arbor(alias = "e_mail")]
    e_mail:    String,
}

/// An alias at the name of a raw identifier, at which the field is stored without its `r#`.
#[derive(AData)]
struct Raw {
    #[arbor(alias = "type")]
    r#type: i64,
}

/// An alias given twice, in one attribute or across two, whether written as a string or as a raw string:
/// each repetition is reported, not the first alone.
#[derive(AData)]
struct Repeated {
    #[arbor(alias = "mail", alias = "mail")]
    email:        String,
    #[arbor(alias = "tel")]
    #[arbor(alias = "phone", alias = r"tel")]
    phone_number: String,
}

fn main() {}
