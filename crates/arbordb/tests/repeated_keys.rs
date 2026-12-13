//! The keys of `#[arbor(...)]` given more than once, in one attribute or in another:
//! each `alias` of a field or of a variant adds a name to load from, and each `index(...)` of a type an index.
//! Any other key given twice to one type, variant, field, element or `index(...)` fails to compile,
//! pointing at the second, rather than keep the last value alone (the cases under `tests/ui/repeated`).

#![cfg(feature = "derive")]

use arbordb::{
    data::Scalar,
    index::{AIndexed, IndexColumn, IndexDef},
    path::VPath,
    AData,
    ArborDb,
};

/// A profile whose fields load from old names: two given in one attribute, two in two attributes.
#[derive(AData, Debug, PartialEq)]
struct Profile {
    #[arbor(alias = "mail", alias = "email_address")]
    email: String,
    #[arbor(alias = "tel")]
    #[arbor(alias = "phone_number")]
    phone: String,
}

/// A profile stored at the first old name of each field.
#[derive(AData)]
struct FirstProfile {
    mail: String,
    tel:  String,
}

/// A profile stored at the second old name of each field.
#[derive(AData)]
struct SecondProfile {
    email_address: String,
    phone_number:  String,
}

/// A mode whose variants load from old tags: two given in one attribute, two in two attributes.
#[derive(AData, Debug, PartialEq)]
enum Mode {
    #[arbor(alias = "on", alias = "enabled")]
    Active,
    #[arbor(alias = "off")]
    #[arbor(alias = "disabled")]
    Idle,
}

/// A mode tagged with each old tag.
#[derive(AData)]
#[arbor(rename_all = "lowercase")]
enum OldMode {
    On,
    Enabled,
    Off,
    Disabled,
}

/// A contact that declares three indexes: two in one attribute, one in another.
#[derive(AData, Debug, PartialEq)]
#[arbor(index(name = "by_email", columns(email)), index(name = "by_phone", columns(phone desc)))]
#[arbor(index(name = "by_both", columns(email, phone), unique))]
struct Contact {
    email: String,
    phone: String,
}

fn contact(email: &str, phone: &str) -> Contact {
    Contact {
        email: email.into(),
        phone: phone.into(),
    }
}

fn column(name: &str) -> VPath {
    VPath::root().child_name(name)
}

#[test]
fn a_field_loads_from_each_of_its_aliases() {
    let db = ArborDb::create_in_memory().unwrap();
    let table = db.open_table("t").unwrap();
    let w = table.write().unwrap();

    w.store(
        "first",
        &FirstProfile {
            mail: String::from("ann@example.io"),
            tel:  String::from("555"),
        },
    )
    .unwrap();
    w.store(
        "second",
        &SecondProfile {
            email_address: String::from("bob@example.io"),
            phone_number:  String::from("777"),
        },
    )
    .unwrap();

    assert_eq!(
        w.load::<Profile>("first").unwrap(),
        Some(Profile {
            email: String::from("ann@example.io"),
            phone: String::from("555"),
        }),
    );
    assert_eq!(
        w.load::<Profile>("second").unwrap(),
        Some(Profile {
            email: String::from("bob@example.io"),
            phone: String::from("777"),
        }),
    );
}

#[test]
fn a_variant_loads_from_each_of_its_aliases() {
    let db = ArborDb::create_in_memory().unwrap();
    let table = db.open_table("t").unwrap();
    let w = table.write().unwrap();

    w.store("on", &OldMode::On).unwrap();
    w.store("enabled", &OldMode::Enabled).unwrap();
    w.store("off", &OldMode::Off).unwrap();
    w.store("disabled", &OldMode::Disabled).unwrap();

    assert_eq!(w.load::<Mode>("on").unwrap(), Some(Mode::Active));
    assert_eq!(w.load::<Mode>("enabled").unwrap(), Some(Mode::Active));
    assert_eq!(w.load::<Mode>("off").unwrap(), Some(Mode::Idle));
    assert_eq!(w.load::<Mode>("disabled").unwrap(), Some(Mode::Idle));
}

#[test]
fn a_type_declares_each_of_its_indexes() {
    let pattern = String::from("contacts/*");

    assert_eq!(
        Contact::index_defs(&pattern),
        vec![
            IndexDef::new(
                String::from("by_email"),
                pattern.clone(),
                vec![IndexColumn::asc(column("email"))],
                false,
            ),
            IndexDef::new(
                String::from("by_phone"),
                pattern.clone(),
                vec![IndexColumn::desc(column("phone"))],
                false,
            ),
            IndexDef::new(
                String::from("by_both"),
                pattern.clone(),
                vec![IndexColumn::asc(column("email")), IndexColumn::asc(column("phone"))],
                true,
            ),
        ],
    );

    let db = ArborDb::create_in_memory().unwrap();
    let table = db.open_table("t").unwrap();
    table.create_indexes::<Contact>(&pattern).unwrap();

    let w = table.write().unwrap();
    w.store("contacts/ann", &contact("ann@example.io", "555")).unwrap();
    w.store("contacts/bob", &contact("bob@example.io", "777")).unwrap();

    // Each index finds the contacts by its own columns, the second one of the first attribute in descending order.
    assert_eq!(
        w.find::<Contact>("by_email", &[Scalar::Str(String::from("bob@example.io"))])
            .unwrap(),
        vec![contact("bob@example.io", "777")],
    );
    assert_eq!(
        w.find::<Contact>("by_phone", &[]).unwrap(),
        vec![contact("bob@example.io", "777"), contact("ann@example.io", "555")],
    );
    assert_eq!(
        w.find::<Contact>(
            "by_both",
            &[
                Scalar::Str(String::from("ann@example.io")),
                Scalar::Str(String::from("555")),
            ],
        )
        .unwrap(),
        vec![contact("ann@example.io", "555")],
    );
}

#[test]
fn a_key_given_twice_fails_to_compile() {
    trybuild::TestCases::new().compile_fail("tests/ui/repeated/*.rs");
}
