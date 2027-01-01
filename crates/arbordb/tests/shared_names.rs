//! Two fields that a derived type would write at the same name: a value holds one vnode per name,
//! so the two would share it, and `store` keep one of them, or merge them.
//!
//! The derive refuses them at compile time (the cases under `tests/ui/names`):
//! two fields of a struct, or of a struct variant, stored at one name,
//! a field stored at the name of a field of a struct flattened beside it, at any depth, whatever the kinds of the two,
//! two flattened structs that hold a field at one name,
//! a field or an element of an internally tagged variant stored at the name of the tag,
//! whether the variant holds it or flattens a struct that does, and an adjacent `content` named like the `tag`.
//! A generic type is checked once its type parameters are known, where it is stored or loaded.
//! A flattened type written by hand declares no names, so the derive checks none:
//! the in-memory writer that builds the value refuses a second write at a leaf,
//! or a vnode where one of another kind stands, and the store then fails and writes nothing;
//! but it keeps a container of the wanted kind, which then merges.
//!
//! A field that loads from an alias, where it is missing at its name, would read another field there,
//! or the tag of an internally tagged variant, as its own: the derive refuses that alias too,
//! whether the alias or the other field belongs to a struct flattened beside the other, at any depth.
//! It refuses as well an alias at a name that the field reads before it, which would read nothing else:
//! the name at which the field is stored, or an alias given to it before.
//! An alias at which no other field of the object is stored still loads the value found there,
//! the identifier of a field that `rename_all` stores at another name included.
//! A field that is never loaded takes no alias (`tests/skipped_fields.rs`).

#![cfg(feature = "derive")]

use std::assert_matches;

use arbordb::{
    access::{Reader, Writer},
    data::{AFlatten, Scalar},
    path::VPath,
    txn::WriteTxn,
    AData,
    AdbError,
    AdbResult,
    ArborDb,
    Value,
};

/// A flattened type written by hand, which stores the derived struct it holds as that struct does,
/// but declares none of its names: the derive of a struct that flattens it checks none at compile time.
#[derive(Debug, PartialEq)]
struct Unchecked<T>(T);

impl<T: AData> AData for Unchecked<T> {
    type Mut<'t> = T::Mut<'t>;
    type Ref<'t> = T::Ref<'t>;

    fn store<W: Writer>(&self, writer: &W, at: &VPath) -> AdbResult<()> {
        self.0.store(writer, at)
    }

    fn load<R: Reader>(reader: &R, at: &VPath) -> AdbResult<Self> {
        Ok(Self(T::load(reader, at)?))
    }
}

impl<T: AData> AFlatten for Unchecked<T> {}

/// A struct with a scalar field `a`, which others flatten by hand.
#[derive(AData, Debug, PartialEq)]
struct Inner {
    a: i64,
}

/// A struct whose flattened field has a field named like one of its own, written after it.
#[derive(AData, Debug, PartialEq)]
struct ShadowAfter {
    a:     i64,
    #[arbor(flatten)]
    inner: Unchecked<Inner>,
}

/// A struct whose flattened field has a field named like one of its own, written before it.
#[derive(AData, Debug, PartialEq)]
struct ShadowBefore {
    #[arbor(flatten)]
    inner: Unchecked<Inner>,
    a:     i64,
}

/// A struct with an object field `a`, which another flattens by hand.
#[derive(AData, Debug, PartialEq)]
struct Outer {
    a: Inner,
}

/// A struct whose flattened field has an object field named like one of its own scalars.
#[derive(AData, Debug, PartialEq)]
struct ShadowKind {
    a:     i64,
    #[arbor(flatten)]
    inner: Unchecked<Outer>,
}

/// A struct with a list field `tags`, which another flattens by hand.
#[derive(AData, Debug, PartialEq)]
struct Tagged {
    tags: Vec<i64>,
}

/// A struct whose flattened field has a list field named like one of its own lists, written after it.
#[derive(AData, Debug, PartialEq)]
struct ShadowList {
    tags:  Vec<i64>,
    #[arbor(flatten)]
    inner: Unchecked<Tagged>,
}

/// A struct that two others flatten.
#[derive(AData, Debug, PartialEq)]
struct Meta {
    created: i64,
}

/// A struct with a field of its own, which flattens a `Meta`.
#[derive(AData, Debug, PartialEq)]
struct Doc {
    title: String,
    #[arbor(flatten)]
    meta:  Meta,
}

/// A struct that another flattens beside a `Doc`, whose field is named apart from those of a `Doc`.
#[derive(AData, Debug, PartialEq)]
struct Audit {
    by: String,
}

/// A struct that flattens two structs, one of which flattens a third in turn, all named apart.
#[derive(AData, Debug, PartialEq)]
struct Page {
    body:  String,
    #[arbor(flatten)]
    doc:   Doc,
    #[arbor(flatten)]
    audit: Audit,
}

/// A struct with a nested (not flattened) struct, whose field shares its name with one of the parent's.
#[derive(AData, Debug, PartialEq)]
struct Nested {
    a:     i64,
    inner: Inner,
}

/// An internally tagged enum whose variants hold fields named apart from the tag.
#[derive(AData, Debug, PartialEq)]
#[arbor(tag = "kind")]
enum Internal {
    Named { a: i64 },
    Tuple(i64, i64),
}

/// An adjacently tagged enum whose tag and content are named apart.
#[derive(AData, Debug, PartialEq)]
#[arbor(tag = "t", content = "c")]
enum Adjacent {
    A(i64),
}

/// Whether `n` is zero: the predicate of `skip_store_if`.
fn is_zero(n: &i64) -> bool {
    *n == 0
}

/// A tally whose `total` is left out of the value when zero, and loads from its old name `sum` where it is missing,
/// at which no field beside it is stored, and whose `audit` is stored, but never loaded.
#[derive(AData, Debug, PartialEq)]
struct Tally {
    #[arbor(alias = "sum", skip_store_if = "is_zero", default)]
    total: i64,
    count: i64,
    #[arbor(skip_load)]
    audit: i64,
}

/// A struct with a field that loads from the alias `title`, which another flattens beside a `Tally`.
#[derive(AData, Debug, PartialEq)]
struct Titled {
    #[arbor(alias = "title")]
    label: String,
}

/// A struct that flattens a `Tally` and a `Titled` beside a field that loads from the alias `name`:
/// none of the three has an alias at which a field of another is stored.
#[derive(AData, Debug, PartialEq)]
struct Account {
    #[arbor(alias = "name")]
    owner:  String,
    #[arbor(flatten)]
    tally:  Tally,
    #[arbor(flatten)]
    titled: Titled,
}

/// An internally tagged enum whose variant holds a field that loads from the alias `sort`, apart from the tag,
/// and flattens a `Titled`, whose alias is apart from the tag too.
#[derive(AData, Debug, PartialEq)]
#[arbor(tag = "kind")]
enum Entry {
    Note {
        #[arbor(alias = "sort", skip_store_if = "String::is_empty", default)]
        category: String,
        #[arbor(flatten)]
        titled:   Titled,
    },
}

/// A contact whose field `rename_all` stores at `userName`, and which loads from its identifier where it is missing,
/// at which a value stored before `rename_all` holds it.
#[derive(AData, Debug, PartialEq)]
#[arbor(rename_all = "camelCase")]
struct Contact {
    #[arbor(alias = "user_name")]
    user_name: String,
}

/// The value stored at `v` before each refused store, which none may change.
fn before() -> Value {
    Value::Leaf(Scalar::I64(0))
}

/// Asserts that storing `value` at `v` is refused with `refusal`, and leaves what `v` held.
fn assert_refused<T: AData>(w: &WriteTxn, value: &T, refusal: &str) {
    let error = w.store("v", value).unwrap_err();

    assert_eq!(error.to_string(), refusal);
    assert_eq!(w.load_value("v").unwrap(), Some(before()));
}

/// An object of the given fields.
fn object<const N: usize>(fields: [(&str, Value); N]) -> Value {
    Value::Node(
        fields
            .into_iter()
            .map(|(name, value)| (name.to_string(), value))
            .collect(),
    )
}

#[test]
fn a_field_that_a_flattened_type_written_by_hand_shadows_is_refused_when_stored_and_writes_nothing() {
    let db = ArborDb::create_in_memory().unwrap();
    let table = db.open_table("t").unwrap();
    let w = table.write().unwrap();
    w.store_value("v", &before()).unwrap();

    // Whichever of the two fields is written first, the second would replace it: the store fails, naming the vnode.
    let refusal = "vnode 'a' is written twice: a value stores one vnode at each path";
    let after = ShadowAfter {
        a:     1,
        inner: Unchecked(Inner {
            a: 2,
        }),
    };
    let before_own = ShadowBefore {
        inner: Unchecked(Inner {
            a: 2,
        }),
        a:     1,
    };

    assert_refused(&w, &after, refusal);
    assert_refused(&w, &before_own, refusal);
    assert_matches!(w.store("v", &after), Err(AdbError::NodeWrittenTwice(at)) if at == VPath::parse("a").unwrap());

    // An object where an earlier field placed a scalar would replace it too.
    let kind = ShadowKind {
        a:     1,
        inner: Unchecked(Outer {
            a: Inner {
                a: 2,
            },
        }),
    };

    assert_refused(&w, &kind, "unexpected vnode at 'a': expected object, found leaf");
}

#[test]
fn a_list_that_a_flattened_type_written_by_hand_shadows_with_a_list_merges_into_it() {
    let db = ArborDb::create_in_memory().unwrap();
    let table = db.open_table("t").unwrap();
    let w = table.write().unwrap();

    // The in-memory writer keeps the list the first field placed, as it keeps any container of the wanted kind,
    // and the second writes its elements into it: both fields then load what the second stored.
    let list = ShadowList {
        tags:  vec![],
        inner: Unchecked(Tagged {
            tags: vec![1, 2],
        }),
    };
    let tags = Value::List(vec![Value::Leaf(Scalar::I64(1)), Value::Leaf(Scalar::I64(2))]);

    w.store("v", &list).unwrap();
    assert_eq!(w.load_value("v").unwrap(), Some(object([("tags", tags)])));

    let loaded = ShadowList {
        tags:  vec![1, 2],
        inner: Unchecked(Tagged {
            tags: vec![1, 2],
        }),
    };

    assert_eq!(w.load::<ShadowList>("v").unwrap(), Some(loaded));
}

#[test]
fn the_fields_of_flattened_structs_named_apart_share_their_parents_object_at_any_depth() {
    let db = ArborDb::create_in_memory().unwrap();
    let table = db.open_table("t").unwrap();
    let w = table.write().unwrap();

    // Two flattened structs, one of which flattens a third, beside a field of the parent: one object holds them all.
    let page = Page {
        body:  String::from("B"),
        doc:   Doc {
            title: String::from("T"),
            meta:  Meta {
                created: 7,
            },
        },
        audit: Audit {
            by: String::from("Ann"),
        },
    };
    let text = |text: &str| Value::Leaf(Scalar::Str(text.to_string()));

    w.store("page", &page).unwrap();
    assert_eq!(
        w.load_value("page").unwrap(),
        Some(object([
            ("body", text("B")),
            ("by", text("Ann")),
            ("created", Value::Leaf(Scalar::I64(7))),
            ("title", text("T")),
        ]))
    );
    assert_eq!(w.load::<Page>("page").unwrap(), Some(page));
}

#[test]
fn a_field_may_share_its_name_with_a_field_of_a_nested_struct_or_a_tag_with_nothing() {
    let db = ArborDb::create_in_memory().unwrap();
    let table = db.open_table("t").unwrap();
    let w = table.write().unwrap();

    // A nested struct has a vnode of its own, so its field `a` is not its parent's.
    let nested = Nested {
        a:     1,
        inner: Inner {
            a: 2,
        },
    };

    w.store("nested", &nested).unwrap();
    assert_eq!(w.load::<Nested>("nested").unwrap(), Some(nested));

    // A tag beside fields named apart from it keeps both, whatever the variant.
    let named = Internal::Named {
        a: 3,
    };

    for (name, value) in [("named", named), ("tuple", Internal::Tuple(4, 5))] {
        w.store(name, &value).unwrap();
        assert_eq!(w.load::<Internal>(name).unwrap(), Some(value));
    }

    w.store("adjacent", &Adjacent::A(6)).unwrap();
    assert_eq!(w.load::<Adjacent>("adjacent").unwrap(), Some(Adjacent::A(6)));
}

#[test]
fn a_field_missing_at_its_name_loads_from_an_alias_at_which_no_other_field_is_stored_or_takes_its_default() {
    let db = ArborDb::create_in_memory().unwrap();
    let table = db.open_table("t").unwrap();
    let w = table.write().unwrap();
    let int = |n: i64| Value::Leaf(Scalar::I64(n));
    let text = |text: &str| Value::Leaf(Scalar::Str(text.to_string()));

    // A total of zero is left out of the value, and loads back as its default, whatever `count` holds;
    // `audit` is stored, but never loaded.
    let tally = Tally {
        total: 0,
        count: 3,
        audit: 5,
    };
    let loaded = Tally {
        audit: 0,
        ..tally
    };

    w.store("tally", &tally).unwrap();
    assert_eq!(
        w.load_value("tally").unwrap(),
        Some(object([("audit", int(5)), ("count", int(3))]))
    );
    assert_eq!(w.load::<Tally>("tally").unwrap(), Some(loaded));

    // A value stored under the old name of `total` loads it from there.
    w.store_value("old_tally", &object([("count", int(3)), ("sum", int(7))]))
        .unwrap();
    assert_eq!(
        w.load::<Tally>("old_tally").unwrap(),
        Some(Tally {
            total: 7,
            count: 3,
            audit: 0,
        })
    );

    // The same, through the structs that an account flattens, beside a field of its own.
    let account = Account {
        owner:  String::from("Ann"),
        tally:  Tally {
            total: 0,
            count: 3,
            audit: 0,
        },
        titled: Titled {
            label: String::from("T"),
        },
    };
    let old_account = object([
        ("count", int(3)),
        ("name", text("Bob")),
        ("sum", int(7)),
        ("title", text("U")),
    ]);

    w.store("account", &account).unwrap();
    assert_eq!(w.load::<Account>("account").unwrap(), Some(account));

    w.store_value("old_account", &old_account).unwrap();
    assert_eq!(
        w.load::<Account>("old_account").unwrap(),
        Some(Account {
            owner:  String::from("Bob"),
            tally:  Tally {
                total: 7,
                count: 3,
                audit: 0,
            },
            titled: Titled {
                label: String::from("U"),
            },
        })
    );

    // An empty category is left out of the value, and loads back empty, rather than as the tag beside it.
    let note = Entry::Note {
        category: String::new(),
        titled:   Titled {
            label: String::from("T"),
        },
    };
    let old_note = object([("kind", text("Note")), ("sort", text("misc")), ("title", text("U"))]);

    w.store("note", &note).unwrap();
    assert_eq!(
        w.load_value("note").unwrap(),
        Some(object([("kind", text("Note")), ("label", text("T"))]))
    );
    assert_eq!(w.load::<Entry>("note").unwrap(), Some(note));

    w.store_value("old_note", &old_note).unwrap();
    assert_eq!(
        w.load::<Entry>("old_note").unwrap(),
        Some(Entry::Note {
            category: String::from("misc"),
            titled:   Titled {
                label: String::from("U"),
            },
        })
    );
}

#[test]
fn a_field_that_rename_all_stores_at_another_name_loads_from_an_alias_at_its_identifier() {
    let db = ArborDb::create_in_memory().unwrap();
    let table = db.open_table("t").unwrap();
    let w = table.write().unwrap();
    let text = |text: &str| Value::Leaf(Scalar::Str(text.to_string()));

    // A contact is stored at the name that `rename_all` gives its field, and loads back from there.
    let contact = Contact {
        user_name: String::from("Ann"),
    };

    w.store("contact", &contact).unwrap();
    assert_eq!(
        w.load_value("contact").unwrap(),
        Some(object([("userName", text("Ann"))]))
    );
    assert_eq!(w.load::<Contact>("contact").unwrap(), Some(contact));

    // A contact stored before `rename_all`, at the identifier of its field, loads from the alias there.
    w.store_value("old_contact", &object([("user_name", text("Bob"))]))
        .unwrap();
    assert_eq!(
        w.load::<Contact>("old_contact").unwrap(),
        Some(Contact {
            user_name: String::from("Bob"),
        })
    );
}

#[test]
fn fields_that_a_derived_type_writes_at_one_name_or_reads_at_the_name_of_another_or_twice_fail_to_compile() {
    trybuild::TestCases::new().compile_fail("tests/ui/names/*.rs");
}

#[test]
fn a_generic_type_whose_flattened_type_shadows_a_field_or_the_tag_fails_to_build_where_it_is_stored_once_per_clash() {
    // A case that must pass has trybuild build the cases, as `cargo build` does, rather than check them:
    // the clash of a generic type is refused once its type parameter is known, which `cargo check` never evaluates.
    // Each clash, of two names or of an alias and a name, has a constant of its own, evaluated once,
    // though the struct is both stored and loaded.
    let cases = trybuild::TestCases::new();

    cases.pass("tests/ui/names/generic/distinct.rs");
    cases.compile_fail("tests/ui/names/generic/shadowed.rs");
    cases.compile_fail("tests/ui/names/generic/packed_shadowed.rs");
    cases.compile_fail("tests/ui/names/generic/variant_shadowed.rs");
    cases.compile_fail("tests/ui/names/generic/aliased.rs");
}
