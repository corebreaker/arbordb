//! The secondary-index public API: `create` / `ensure` / `delete` and back-fill.
//!
//! A column of an index that `#[derive(AData)]` declares reads its field where the struct stores it, at its name,
//! else at the first of the field's aliases present, as `load` reads it:
//! one that names a field with no vnode of its own fails to compile (the cases under `tests/ui/index`).
//! It never reads the field's `default`: a value that misses the field loads with it, but is indexed under `Null`.
//!
//! Each index of a type takes a name of its own, since a table registers one index per name:
//! two `index(...)` of one name fail to compile (`tests/ui/index/names.rs`),
//! and a type whose `AIndexed` impl, written by hand, declares two is refused before any of its indexes is registered.
//!
//! The indexes of a type are registered in one transaction:
//! a call that fails on one of them, at its registration or at its back-fill, registers none of them,
//! nor records the features that the database would require with them.
//!
//! Each column of an index reads a path of its own:
//! a field named in two columns of one `index(...)` fails to compile (`tests/ui/index/repeated_columns.rs`),
//! and a table refuses an `IndexDef` built by hand with two columns at one path.
//!
//! An index has one column at least:
//! an `index(...)` whose `columns()` names none fails to compile (`tests/ui/index/no_columns.rs`),
//! and a table refuses an `IndexDef` built by hand with none.
//!
//! An index has no part that reads nothing, whatever the values of its table:
//! a table refuses a pattern that can select no value, the empty one or one with a segment `.` or `..`,
//! and an `IndexDef` built by hand with an alias that its column would never read.
//! Its name is any text, which is never read as a path.
//! Its pattern may start with a `/`, as an access path may, and makes the same index as without it.
//!
//! A column names a field whose type may be stored as a scalar other than `Null`:
//! one on a struct, a list, a map or a tagged enum fails to compile (`tests/ui/index/scalars.rs`),
//! and so does one on the type parameter of a generic struct, once it is known (`tests/ui/index/generic`).
//! An untagged enum, a type stored as a string, a field that a function of its own stores,
//! and a typed key that names its struct as `Self`, are indexed by the scalar that they store.
//!
//! A column that goes through a field to one of the struct that it holds (`columns(order.id)`)
//! is told in `nested_columns.rs`.

#![cfg(feature = "derive")]

mod older_indexes;

use std::{assert_matches, collections::BTreeMap, marker::PhantomData, path::Path};

use redb::{Database, ReadableDatabase, ReadableTable, TableDefinition};

use arbordb::{
    access::{Reader, Writer},
    data::{Leaf, LeafMut, Scalar},
    index::{AIndexed, IndexColumn, IndexDef, Nulls},
    path::{APath, VPath},
    txn::WriteTxn,
    AData,
    AdbError,
    AdbResult,
    ArborDb,
    Table,
    Value,
};

#[derive(AData, Debug, Clone, PartialEq)]
#[arbor(index(name = "by_age", columns(age)))]
struct Member {
    handle: String,
    age:    i64,
}

fn member(handle: &str, age: i64) -> Member {
    Member {
        handle: handle.into(),
        age,
    }
}

fn by_age(name: &str, unique: bool) -> IndexDef {
    IndexDef::new(
        String::from(name),
        String::from("members/*"),
        vec![IndexColumn::asc(VPath::root().child_name("age"))],
        unique,
    )
}

#[test]
fn table_name_and_ensure_indexes_from_a_type() {
    let db = ArborDb::create_in_memory().unwrap();
    let table = db.open_table("members").unwrap();

    assert_eq!(table.name(), "members");

    // `ensure_indexes` creates every index the type declares, idempotently by name.
    table.ensure_indexes::<Member>("members/*").unwrap();
    assert!(table.has_index("by_age").unwrap());

    table.ensure_indexes::<Member>("members/*").unwrap();
    assert!(table.has_index("by_age").unwrap());
}

#[test]
fn create_ensure_and_delete_declared_indexes() {
    let db = ArborDb::create_in_memory().unwrap();
    let table = db.open_table("t").unwrap();

    // The type declares one index; create + back-fill it.
    table.create_indexes::<Member>("members/*").unwrap();

    assert!(table.has_index("by_age").unwrap());
    assert_eq!(table.index_def("by_age").unwrap().unwrap(), by_age("by_age", false),);

    // Idempotent for the identical definition.
    table.create_indexes::<Member>("members/*").unwrap();
    assert!(table.has_index("by_age").unwrap());

    // Dropping the declared indexes removes exactly the one that existed.
    assert_eq!(table.delete_indexes::<Member>().unwrap(), 1);
    assert!(!table.has_index("by_age").unwrap());
    assert!(table.index_def("by_age").unwrap().is_none());

    // A second drop is a no-op.
    assert_eq!(table.delete_indexes::<Member>().unwrap(), 0);
}

#[test]
fn a_pattern_may_start_with_a_slash_and_makes_the_same_index_as_without_it() {
    let db = ArborDb::create_in_memory().unwrap();
    let table = db.open_table("t").unwrap();

    {
        let w = table.write().unwrap();
        w.store("/members/ann", &member("ann", 30)).unwrap();
        w.commit().unwrap();
    }

    // Registered with the `/` or without it, an index is the same one for a call that writes its pattern the other way.
    for [first, next] in [["/members/*", "members/*"], ["members/*", "/members/*"]] {
        table.create_indexes::<Member>(first).unwrap();
        assert_eq!(table.index_def("by_age").unwrap(), Some(by_age("by_age", false)));

        table.create_indexes::<Member>(next).unwrap();
        table.ensure_indexes::<Member>(next).unwrap();

        // The back-fill, then a write, each found the members.
        let w = table.write().unwrap();
        w.store("members/bob", &member("bob", 20)).unwrap();
        assert_eq!(
            w.find::<Member>("by_age", &[]).unwrap(),
            [member("bob", 20), member("ann", 30)]
        );
        drop(w);

        assert_eq!(table.delete_indexes::<Member>().unwrap(), 1);
    }
}

#[test]
fn dropping_an_index_with_entries_clears_its_key_block() {
    let db = ArborDb::create_in_memory().unwrap();
    let table = db.open_table("t").unwrap();
    table.create_indexes::<Member>("members/*").unwrap();

    // Store indexed data so the index holds physical entries to sweep.
    {
        let w = table.write().unwrap();
        w.store::<Member>("members/a", &member("a", 30)).unwrap();
        w.store::<Member>("members/b", &member("b", 40)).unwrap();
        w.commit().unwrap();
    }
    assert_eq!(table.read().unwrap().find::<Member>("by_age", &[]).unwrap().len(), 2);

    // Dropping the index scans its id block and removes every entry.
    assert_eq!(table.delete_indexes::<Member>().unwrap(), 1);
    assert!(!table.has_index("by_age").unwrap());
    assert_matches!(
        table.read().unwrap().find::<Member>("by_age", &[]),
        Err(AdbError::IndexNotFound { .. })
    );
}

#[test]
fn ensure_index_is_idempotent_by_name_while_create_index_rejects_a_clash() {
    let db = ArborDb::create_in_memory().unwrap();
    let table = db.open_table("t").unwrap();

    let asc = by_age("i", false);
    let desc = IndexDef::new(
        String::from("i"),
        String::from("members/*"),
        vec![IndexColumn::desc(VPath::root().child_name("age"))],
        false,
    );

    table.ensure_index(&asc).unwrap();
    // `ensure_index` leaves the present index untouched, even with a divergent def.
    table.ensure_index(&desc).unwrap();
    assert_eq!(table.index_def("i").unwrap().unwrap(), asc);

    // `create_index` instead rejects a name clash with a different definition.
    assert_matches!(table.create_index(&desc), Err(AdbError::SchemaMismatch(_)));
}

#[test]
fn create_index_backfills_pre_existing_data() {
    let db = ArborDb::create_in_memory().unwrap();
    let table = db.open_table("t").unwrap();

    // Write data BEFORE the index exists.
    {
        let w = table.write().unwrap();
        w.store::<Member>("members/a", &member("a", 30)).unwrap();
        w.store::<Member>("members/b", &member("b", 40)).unwrap();
        w.commit().unwrap();
    }

    // A unique index over the (distinct) pre-existing ages back-fills cleanly.
    table.create_index(&by_age("u_age", true)).unwrap();
    assert!(table.has_index("u_age").unwrap());
}

#[test]
fn a_unique_index_over_duplicate_data_fails_to_back_fill() {
    let db = ArborDb::create_in_memory().unwrap();
    let table = db.open_table("t").unwrap();

    {
        let w = table.write().unwrap();
        w.store::<Member>("members/a", &member("a", 30)).unwrap();
        w.store::<Member>("members/b", &member("b", 30)).unwrap();
        w.commit().unwrap();
    }

    // The back-fill hits the duplicate age and rejects the unique index; because it
    // ran at all, the index's entries were actually built.
    assert_matches!(
        table.create_index(&by_age("u_age", true)),
        Err(AdbError::UniqueViolation { .. })
    );

    // The failed creation left no index registered.
    assert!(!table.has_index("u_age").unwrap());
}

#[test]
fn find_and_query_return_entities_in_index_order() {
    let db = ArborDb::create_in_memory().unwrap();
    let table = db.open_table("t").unwrap();
    table.create_indexes::<Member>("members/*").unwrap();

    {
        let w = table.write().unwrap();
        w.store::<Member>("members/c", &member("c", 30)).unwrap();
        w.store::<Member>("members/a", &member("a", 10)).unwrap();
        w.store::<Member>("members/b", &member("b", 20)).unwrap();
        w.commit().unwrap();
    }

    let r = table.read().unwrap();

    // Exact match on the age column.
    assert_eq!(
        r.find::<Member>("by_age", &[Scalar::I64(20)]).unwrap(),
        vec![member("b", 20)]
    );

    // Empty prefix: every indexed entity, ascending by age.
    assert_eq!(
        r.find::<Member>("by_age", &[]).unwrap(),
        vec![member("a", 10), member("b", 20), member("c", 30)],
    );

    // Reversed: descending by age.
    assert_eq!(
        r.query("by_age").reversed().run::<Member>().unwrap(),
        vec![member("c", 30), member("b", 20), member("a", 10)],
    );

    // An unknown index and an over-long prefix are reported.
    assert_matches!(r.find::<Member>("nope", &[]), Err(AdbError::IndexNotFound { .. }));
    assert_matches!(
        r.find::<Member>("by_age", &[Scalar::I64(1), Scalar::I64(2)]),
        Err(AdbError::IndexArity { .. })
    );
}

#[derive(AData, Debug, Clone, PartialEq)]
#[arbor(index(name = "by_city_age", columns(city, age)))]
struct Resident {
    city: String,
    age:  i64,
}

fn resident(city: &str, age: i64) -> Resident {
    Resident {
        city: city.into(),
        age,
    }
}

#[test]
fn prefix_match_on_a_composite_index() {
    let db = ArborDb::create_in_memory().unwrap();
    let table = db.open_table("t").unwrap();
    table.create_indexes::<Resident>("residents/*").unwrap();

    {
        let w = table.write().unwrap();
        w.store::<Resident>("residents/1", &resident("paris", 40)).unwrap();
        w.store::<Resident>("residents/2", &resident("lyon", 25)).unwrap();
        w.store::<Resident>("residents/3", &resident("paris", 30)).unwrap();
        w.commit().unwrap();
    }

    let r = table.read().unwrap();

    // A one-column prefix matches every resident of that city, ordered by age.
    assert_eq!(
        r.find::<Resident>("by_city_age", &[Scalar::Str(String::from("paris"))])
            .unwrap(),
        vec![resident("paris", 30), resident("paris", 40)],
    );

    // The full column tuple is an exact match.
    assert_eq!(
        r.find::<Resident>("by_city_age", &[Scalar::Str(String::from("lyon")), Scalar::I64(25)])
            .unwrap(),
        vec![resident("lyon", 25)],
    );
}

/// A subscriber whose `email` is optional, yet unique whenever it is present — the
/// shape that needs a unique index to treat `Null`s as distinct.
#[derive(AData, Debug, Clone, PartialEq)]
#[arbor(index(name = "by_email", columns(email), unique))]
struct Subscriber {
    name:  String,
    email: Option<String>,
}

/// `Subscriber` as it was stored before it gained its `email` field.
#[derive(AData, Debug, Clone, PartialEq)]
struct EarlySubscriber {
    name: String,
}

fn subscriber(name: &str, email: Option<&str>) -> Subscriber {
    Subscriber {
        name:  name.into(),
        email: email.map(String::from),
    }
}

fn early_subscriber(name: &str) -> EarlySubscriber {
    EarlySubscriber {
        name: name.into(),
    }
}

fn email(address: &str) -> Scalar {
    Scalar::Str(String::from(address))
}

/// The sorted names of `subscribers`: entities that share a `Null` column come back
/// in entity-key order, which a test cannot predict.
fn names(subscribers: Vec<Subscriber>) -> Vec<String> {
    let mut names = subscribers
        .into_iter()
        .map(|subscriber| subscriber.name)
        .collect::<Vec<_>>();

    names.sort();
    names
}

#[test]
fn a_unique_index_admits_any_number_of_none_values() {
    let db = ArborDb::create_in_memory().unwrap();
    let table = db.open_table("t").unwrap();
    table.create_indexes::<Subscriber>("subscribers/*").unwrap();

    {
        let w = table.write().unwrap();
        w.store("subscribers/alice", &subscriber("alice", None)).unwrap();
        // A second `None` is no duplicate: a unique index treats `Null`s as distinct.
        w.store("subscribers/bob", &subscriber("bob", None)).unwrap();
        w.store("subscribers/carol", &subscriber("carol", Some("carol@example.io")))
            .unwrap();
        w.commit().unwrap();
    }

    let r = table.read().unwrap();

    // The `None`s are still indexed — under `Null`, which a query can match and which
    // sorts before every present value.
    assert_eq!(names(r.find("by_email", &[Scalar::Null]).unwrap()), ["alice", "bob"]);
    assert_eq!(
        r.find::<Subscriber>("by_email", &[]).unwrap().last(),
        Some(&subscriber("carol", Some("carol@example.io"))),
    );

    // A present value stays unique.
    let w = table.write().unwrap();
    assert_matches!(
        w.store("subscribers/eve", &subscriber("eve", Some("carol@example.io"))),
        Err(AdbError::UniqueViolation { .. })
    );
}

#[test]
fn a_unique_index_back_fills_over_values_stored_before_its_column_existed() {
    let db = ArborDb::create_in_memory().unwrap();
    let table = db.open_table("t").unwrap();

    {
        let w = table.write().unwrap();
        w.store("subscribers/alice", &early_subscriber("alice")).unwrap();
        w.store("subscribers/bob", &early_subscriber("bob")).unwrap();
        w.commit().unwrap();
    }

    // Neither value has an `email` yet: the back-fill indexes both under `Null` instead
    // of rejecting the second one, and the index is registered.
    table.create_indexes::<Subscriber>("subscribers/*").unwrap();
    assert!(table.has_index("by_email").unwrap());

    let r = table.read().unwrap();
    assert_eq!(names(r.find("by_email", &[Scalar::Null]).unwrap()), ["alice", "bob"]);
}

#[test]
fn a_value_moving_in_and_out_of_null_keeps_a_unique_index_in_sync() {
    let db = ArborDb::create_in_memory().unwrap();
    let table = db.open_table("t").unwrap();
    table.create_indexes::<Subscriber>("subscribers/*").unwrap();

    let w = table.write().unwrap();
    w.store("subscribers/alice", &subscriber("alice", None)).unwrap();
    w.store("subscribers/bob", &subscriber("bob", None)).unwrap();

    // alice takes an address: she leaves `Null` and now holds it.
    w.store("subscribers/alice", &subscriber("alice", Some("shared@example.io")))
        .unwrap();
    assert_eq!(names(w.find("by_email", &[Scalar::Null]).unwrap()), ["bob"]);
    assert_eq!(
        names(w.find("by_email", &[email("shared@example.io")]).unwrap()),
        ["alice"]
    );

    // She gives it back, which frees it for bob.
    w.store("subscribers/alice", &subscriber("alice", None)).unwrap();
    w.store("subscribers/bob", &subscriber("bob", Some("shared@example.io")))
        .unwrap();
    assert_eq!(names(w.find("by_email", &[Scalar::Null]).unwrap()), ["alice"]);
    assert_eq!(
        names(w.find("by_email", &[email("shared@example.io")]).unwrap()),
        ["bob"]
    );

    // Removing a `Null` entity drops its entry.
    assert!(w.rm("subscribers/alice").unwrap());
    assert!(w.find::<Subscriber>("by_email", &[Scalar::Null]).unwrap().is_empty());
    w.commit().unwrap();
}

/// A seat in a team, whose optional handle is unique within the team when present.
#[derive(AData, Debug, Clone, PartialEq)]
#[arbor(index(name = "by_team_handle", columns(team, handle), unique))]
struct Seat {
    team:   String,
    handle: Option<String>,
}

fn seat(team: &str, handle: Option<&str>) -> Seat {
    Seat {
        team:   team.into(),
        handle: handle.map(String::from),
    }
}

#[test]
fn a_composite_unique_tuple_holding_a_null_is_never_a_duplicate() {
    let db = ArborDb::create_in_memory().unwrap();
    let table = db.open_table("t").unwrap();
    table.create_indexes::<Seat>("seats/*").unwrap();

    let w = table.write().unwrap();

    // `(eng, Null)` twice: a tuple holding a `Null` never collides, whatever its other
    // columns hold.
    w.store("seats/1", &seat("eng", None)).unwrap();
    w.store("seats/2", &seat("eng", None)).unwrap();
    w.store("seats/3", &seat("eng", Some("lead"))).unwrap();
    // The same handle in another team is another tuple.
    w.store("seats/4", &seat("ops", Some("lead"))).unwrap();

    // A one-column prefix finds the whole team, its `Null` handles first.
    assert_eq!(
        w.find::<Seat>("by_team_handle", &[Scalar::Str(String::from("eng"))])
            .unwrap(),
        [seat("eng", None), seat("eng", None), seat("eng", Some("lead"))],
    );

    // A complete tuple with no `Null` stays unique.
    assert_matches!(
        w.store("seats/5", &seat("eng", Some("lead"))),
        Err(AdbError::UniqueViolation { .. })
    );
}

/// `Subscriber` with an `email` unique even when absent: at most one subscriber may
/// go without one, as under every unique index of ArborDb 1.0.0.
#[derive(AData, Debug, Clone, PartialEq)]
#[arbor(index(name = "by_email", columns(email), unique(nulls-not-distinct)))]
struct StrictSubscriber {
    name:  String,
    email: Option<String>,
}

fn strict_subscriber(name: &str, email: Option<&str>) -> StrictSubscriber {
    StrictSubscriber {
        name:  name.into(),
        email: email.map(String::from),
    }
}

#[test]
fn a_unique_index_whose_nulls_are_not_distinct_admits_a_single_none() {
    let db = ArborDb::create_in_memory().unwrap();
    let table = db.open_table("t").unwrap();
    table.create_indexes::<StrictSubscriber>("subscribers/*").unwrap();

    // The registry keeps the setting: declaring the type again is a no-op, while the
    // same index with `Null`s distinct is another schema.
    assert_eq!(
        table.index_def("by_email").unwrap().map(|def| def.nulls()),
        Some(Nulls::NotDistinct),
    );
    table.create_indexes::<StrictSubscriber>("subscribers/*").unwrap();
    assert_matches!(
        table.create_indexes::<Subscriber>("subscribers/*"),
        Err(AdbError::SchemaMismatch(_))
    );

    let w = table.write().unwrap();
    w.store("subscribers/alice", &strict_subscriber("alice", None)).unwrap();
    w.store("subscribers/bob", &strict_subscriber("bob", Some("bob@example.io")))
        .unwrap();

    // A second `None` is a duplicate: the `Null`s compare equal.
    assert_matches!(
        w.store("subscribers/carol", &strict_subscriber("carol", None)),
        Err(AdbError::UniqueViolation { .. })
    );
}

#[test]
fn a_unique_index_whose_nulls_are_not_distinct_rejects_a_second_none_on_back_fill() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("db.redb");

    {
        let db = ArborDb::create(&path).unwrap();
        let table = db.open_table("t").unwrap();

        let w = table.write().unwrap();
        w.store("subscribers/alice", &strict_subscriber("alice", None)).unwrap();
        w.store("subscribers/bob", &strict_subscriber("bob", None)).unwrap();
        w.commit().unwrap();

        assert_matches!(
            table.create_indexes::<StrictSubscriber>("subscribers/*"),
            Err(AdbError::UniqueViolation { .. })
        );
        assert!(!table.has_index("by_email").unwrap());
    }

    // The failed registration left no trace, its requirement included.
    assert!(required_features(&path).is_empty());

    // The default index admits both.
    let db = ArborDb::open(&path).unwrap();
    let table = db.open_table("t").unwrap();
    table.create_indexes::<Subscriber>("subscribers/*").unwrap();
    assert_eq!(
        table.index_def("by_email").unwrap().map(|def| def.nulls()),
        Some(Nulls::Distinct),
    );
}

/// A contact whose indexed fields are each stored at its name, under an attribute of its own:
/// `rename` stores `age` at `years`, `skip_load` stores `email` but never loads it back,
/// and `skip_store_if` leaves `nickname` out of the value when it is empty, which its `default` loads back.
#[derive(AData, Debug, Clone, PartialEq)]
#[arbor(index(name = "by_age", columns(age)))]
#[arbor(index(name = "by_email", columns(email)))]
#[arbor(index(name = "by_nickname", columns(nickname)))]
struct Contact {
    name:     String,
    #[arbor(rename = "years")]
    age:      i64,
    #[arbor(skip_load)]
    email:    String,
    #[arbor(skip_store_if = "String::is_empty", default)]
    nickname: String,
}

fn contact(name: &str, age: i64, email: &str, nickname: &str) -> Contact {
    Contact {
        name: name.into(),
        age,
        email: email.into(),
        nickname: nickname.into(),
    }
}

#[test]
fn a_column_reads_its_field_where_the_struct_stores_it_whatever_attribute_stores_it_there() {
    let db = ArborDb::create_in_memory().unwrap();
    let table = db.open_table("t").unwrap();
    table.create_indexes::<Contact>("contacts/*").unwrap();

    let w = table.write().unwrap();
    w.store("contacts/ann", &contact("Ann", 30, "ann@example.io", "Annie"))
        .unwrap();
    w.store("contacts/bob", &contact("Bob", 40, "bob@example.io", ""))
        .unwrap();

    // Each index finds a contact by the value of its field, though `email` is never loaded back.
    assert_eq!(
        w.find::<Contact>("by_age", &[Scalar::I64(40)]).unwrap(),
        vec![contact("Bob", 40, "", "")],
    );
    assert_eq!(
        w.find::<Contact>("by_email", &[email("ann@example.io")]).unwrap(),
        vec![contact("Ann", 30, "", "Annie")],
    );
    assert_eq!(
        w.find::<Contact>("by_nickname", &[Scalar::Str(String::from("Annie"))])
            .unwrap(),
        vec![contact("Ann", 30, "", "Annie")],
    );

    // An empty nickname, left out of the value, is indexed under `Null`, as a `None` is,
    // though Bob loads with it, his nickname's default: a query for the empty nickname misses him.
    assert_eq!(
        w.find::<Contact>("by_nickname", &[Scalar::Null]).unwrap(),
        vec![contact("Bob", 40, "", "")],
    );
    assert!(
        w.find::<Contact>("by_nickname", &[Scalar::Str(String::new())])
            .unwrap()
            .is_empty()
    );
}

/// A tally whose `total` was stored under `sum` before it was renamed, and still loads from there,
/// a total that no two tallies may share.
#[derive(AData, Debug, Clone, PartialEq)]
#[arbor(index(name = "by_total", columns(total), unique))]
struct Tally {
    name:  String,
    #[arbor(alias = "sum")]
    total: i64,
}

fn tally(name: &str, total: i64) -> Tally {
    Tally {
        name: name.into(),
        total,
    }
}

/// A tally as the value holds it, at each of the given names of its total: `sum` before the rename, `total` after.
fn stored_tally(name: &str, totals: &[(&str, i64)]) -> Value {
    let name = (String::from("name"), Value::Leaf(Scalar::Str(name.into())));
    let totals = totals
        .iter()
        .map(|(at, total)| (String::from(*at), Value::Leaf(Scalar::I64(*total))));

    Value::Node(BTreeMap::from_iter([name].into_iter().chain(totals)))
}

/// The index of `Tally`, as a release that followed no alias registered it: over `total` alone.
fn by_total_without_alias() -> IndexDef {
    IndexDef::new(
        String::from("by_total"),
        String::from("tallies/*"),
        vec![IndexColumn::asc(VPath::root().child_name("total"))],
        true,
    )
}

#[test]
fn a_value_stored_under_an_alias_is_indexed_under_the_value_it_loads_with() {
    let db = ArborDb::create_in_memory().unwrap();
    let table = db.open_table("t").unwrap();

    {
        let w = table.write().unwrap();
        w.store_value("tallies/old", &stored_tally("old", &[("sum", 7)]))
            .unwrap();
        w.commit().unwrap();
    }

    // The back-fill reads the old tally's total at its alias, from which it loads, rather than `Null`.
    table.create_indexes::<Tally>("tallies/*").unwrap();

    let w = table.write().unwrap();
    assert_eq!(w.load::<Tally>("tallies/old").unwrap(), Some(tally("old", 7)));
    assert_eq!(
        w.find::<Tally>("by_total", &[Scalar::I64(7)]).unwrap(),
        [tally("old", 7)]
    );
    assert!(w.find::<Tally>("by_total", &[Scalar::Null]).unwrap().is_empty());

    // So the unique index refuses a new tally of the same total.
    assert_matches!(
        w.store("tallies/new", &tally("new", 7)),
        Err(AdbError::UniqueViolation { .. })
    );

    // A store reads the alias too; and a value that holds both names is indexed under the one at its name,
    // which `load` reads: the 8 at its alias, which the older tally holds, is no duplicate.
    w.store_value("tallies/older", &stored_tally("older", &[("sum", 8)]))
        .unwrap();
    w.store_value("tallies/both", &stored_tally("both", &[("sum", 8), ("total", 10)]))
        .unwrap();

    assert_eq!(
        w.find::<Tally>("by_total", &[Scalar::I64(8)]).unwrap(),
        [tally("older", 8)]
    );
    assert_eq!(
        w.find::<Tally>("by_total", &[Scalar::I64(10)]).unwrap(),
        [tally("both", 10)]
    );

    // Stored again, at its name, the old tally leaves the total it held at its alias, which frees it.
    w.store("tallies/old", &tally("old", 9)).unwrap();
    w.store("tallies/new", &tally("new", 7)).unwrap();

    assert_eq!(
        w.find::<Tally>("by_total", &[]).unwrap(),
        [tally("new", 7), tally("older", 8), tally("old", 9), tally("both", 10)],
    );
    w.commit().unwrap();
}

#[test]
fn an_index_registered_without_the_aliases_of_its_column_is_another_schema() {
    let db = ArborDb::create_in_memory().unwrap();
    let table = db.open_table("t").unwrap();

    {
        let w = table.write().unwrap();
        w.store_value("tallies/old", &stored_tally("old", &[("sum", 7)]))
            .unwrap();
        w.commit().unwrap();
    }

    // Registered without its alias, the index holds the old tally under `Null`.
    table.create_index(&by_total_without_alias()).unwrap();

    {
        let r = table.read().unwrap();
        assert_eq!(r.find::<Tally>("by_total", &[Scalar::Null]).unwrap(), [tally("old", 7)]);
    }

    // The type declares it with its alias: another schema, which `ensure_indexes` leaves as it is.
    assert_matches!(
        table.create_indexes::<Tally>("tallies/*"),
        Err(AdbError::SchemaMismatch(_))
    );

    table.ensure_indexes::<Tally>("tallies/*").unwrap();
    assert_eq!(table.index_def("by_total").unwrap(), Some(by_total_without_alias()));

    // Created again, the index reads the alias.
    assert!(table.delete_index("by_total").unwrap());
    table.create_indexes::<Tally>("tallies/*").unwrap();

    let r = table.read().unwrap();
    assert_eq!(
        r.find::<Tally>("by_total", &[Scalar::I64(7)]).unwrap(),
        [tally("old", 7)]
    );
    assert!(r.find::<Tally>("by_total", &[Scalar::Null]).unwrap().is_empty());
}

/// A player whose `rank`, which no two players may share, came after the first players were stored:
/// those load with the default rank, 0.
#[derive(AData, Debug, Clone, PartialEq)]
#[arbor(index(name = "by_rank", columns(rank), unique))]
struct Player {
    name: String,
    #[arbor(default)]
    rank: i64,
}

fn player(name: &str, rank: i64) -> Player {
    Player {
        name: name.into(),
        rank,
    }
}

/// A player as stored before `rank` existed: its name alone.
fn early_player(name: &str) -> Value {
    let name = (String::from("name"), Value::Leaf(Scalar::Str(name.into())));

    Value::Node(BTreeMap::from([name]))
}

/// The sorted names of the players that `by_rank` holds under `rank`:
/// players under `Null` come back in entity-key order, which a test cannot predict.
fn ranked(w: &WriteTxn, rank: Scalar) -> Vec<String> {
    let mut names = w
        .find::<Player>("by_rank", &[rank])
        .unwrap()
        .into_iter()
        .map(|player| player.name)
        .collect::<Vec<_>>();

    names.sort();
    names
}

#[test]
fn a_value_missing_a_field_loads_with_its_default_but_is_indexed_under_null() {
    let db = ArborDb::create_in_memory().unwrap();
    let table = db.open_table("t").unwrap();

    {
        let w = table.write().unwrap();
        w.store_value("players/old", &early_player("old")).unwrap();
        w.store_value("players/older", &early_player("older")).unwrap();
        w.commit().unwrap();
    }

    // Both players load with the default rank, but a column reads what the value stores, never a default:
    // the back-fill indexes both under `Null`, rather than refuse the second one as a duplicate of the first.
    table.create_indexes::<Player>("players/*").unwrap();

    let w = table.write().unwrap();
    assert_eq!(w.load::<Player>("players/old").unwrap(), Some(player("old", 0)));
    assert_eq!(w.load::<Player>("players/older").unwrap(), Some(player("older", 0)));
    assert_eq!(ranked(&w, Scalar::Null), ["old", "older"]);
    assert!(ranked(&w, Scalar::I64(0)).is_empty());

    // So the unique index takes neither for a duplicate of a new player of the default rank,
    // which a query for that rank finds alone.
    w.store("players/new", &player("new", 0)).unwrap();
    assert_eq!(ranked(&w, Scalar::I64(0)), ["new"]);

    // Storing again the value an old player loads with writes its rank, which the new player holds:
    // the unique index refuses the store, which is taken back whole, and the old player stays under `Null`.
    let old = w.load::<Player>("players/old").unwrap().unwrap();
    assert_matches!(w.store("players/old", &old), Err(AdbError::UniqueViolation { .. }));
    assert_eq!(w.load_value("players/old").unwrap(), Some(early_player("old")));
    assert_eq!(ranked(&w, Scalar::Null), ["old", "older"]);

    // Once the new player leaves that rank, the old one moves from `Null` to it.
    w.store("players/new", &player("new", 1)).unwrap();
    w.store("players/old", &old).unwrap();
    assert_eq!(ranked(&w, Scalar::I64(0)), ["old"]);
    assert_eq!(ranked(&w, Scalar::Null), ["older"]);
    w.commit().unwrap();
}

/// A handle stored bare, without a tag: a number or a name as a scalar, a pair as a list.
#[derive(AData, Debug, PartialEq)]
#[arbor(untagged)]
enum Handle {
    Id(i64),
    Name(String),
    Pair(i64, i64),
}

/// An account indexed by its handle, an untagged enum whose newtype variants store a scalar bare:
/// a column on it compiles, though a pair, stored as a list, reads as `Null`.
#[derive(AData, Debug, PartialEq)]
#[arbor(index(name = "by_handle", columns(handle)))]
struct Account {
    owner:  String,
    handle: Handle,
}

fn account(owner: &str, handle: Handle) -> Account {
    Account {
        owner: owner.into(),
        handle,
    }
}

#[test]
fn a_column_on_an_untagged_enum_finds_a_value_by_the_scalar_that_its_variant_stores() {
    let db = ArborDb::create_in_memory().unwrap();
    let table = db.open_table("t").unwrap();

    table.create_indexes::<Account>("accounts/*").unwrap();

    let w = table.write().unwrap();
    w.store("accounts/ann", &account("ann", Handle::Id(7))).unwrap();
    w.store("accounts/bob", &account("bob", Handle::Name(String::from("bobby"))))
        .unwrap();
    w.store("accounts/cat", &account("cat", Handle::Pair(1, 2))).unwrap();

    // A newtype variant stores its element bare, a scalar here, which the column reads;
    // a pair is a list, which it reads as `Null`.
    let found = |value: Scalar| w.find::<Account>("by_handle", &[value]).unwrap();

    assert_eq!(found(Scalar::I64(7)), [account("ann", Handle::Id(7))]);
    assert_eq!(
        found(Scalar::Str(String::from("bobby"))),
        [account("bob", Handle::Name(String::from("bobby")))]
    );
    assert_eq!(found(Scalar::Null), [account("cat", Handle::Pair(1, 2))]);
}

/// A plan, an enum of unit variants alone, stored as its name: `into` and `try_from` take a `String`.
#[derive(AData, Debug, Clone, PartialEq)]
#[arbor(into = "String", try_from = "String")]
enum Plan {
    Free,
    Paid,
}

impl From<Plan> for String {
    fn from(plan: Plan) -> Self {
        let name = match plan {
            Plan::Free => "free",
            Plan::Paid => "paid",
        };

        String::from(name)
    }
}

impl TryFrom<String> for Plan {
    type Error = String;

    fn try_from(name: String) -> Result<Self, Self::Error> {
        match name.as_str() {
            "free" => Ok(Self::Free),
            "paid" => Ok(Self::Paid),
            _ => Err(format!("unknown plan: {name}")),
        }
    }
}

/// A tier, an enum of unit variants alone, which a column could not read: external tagging stores it as an object,
/// `{"Gold": Null}`.
#[derive(AData, Debug, PartialEq)]
enum Tier {
    Gold,
    Silver,
}

/// Stores a tier as its name, and loads it from its name: the module of `with`.
mod tier_name {
    use arbordb::{
        access::{Reader, Writer},
        path::VPath,
        AData,
        AdbError,
        AdbResult,
    };

    use super::Tier;

    /// Stores the name of `tier`.
    pub fn store<W: Writer>(tier: &Tier, writer: &W, at: &VPath) -> AdbResult<()> {
        let name = match tier {
            Tier::Gold => "gold",
            Tier::Silver => "silver",
        };

        String::from(name).store(writer, at)
    }

    /// Loads a tier from its name.
    pub fn load<R: Reader>(reader: &R, at: &VPath) -> AdbResult<Tier> {
        match String::load(reader, at)?.as_str() {
            "gold" => Ok(Tier::Gold),
            "silver" => Ok(Tier::Silver),
            other => Err(AdbError::Conversion(format!("unknown tier: {other}"))),
        }
    }
}

/// A customer indexed by its plan and by its tier, two enums of unit variants alone, each stored as its name:
/// the plan as the string that its type is stored as, the tier through a function of its own,
/// which the derive cannot tell what it stores.
#[derive(AData, Debug, PartialEq)]
#[arbor(index(name = "by_plan", columns(plan)))]
#[arbor(index(name = "by_tier", columns(tier)))]
struct Customer {
    name: String,
    plan: Plan,
    #[arbor(with = "tier_name")]
    tier: Tier,
}

fn customer(name: &str, plan: Plan, tier: Tier) -> Customer {
    Customer {
        name: name.into(),
        plan,
        tier,
    }
}

#[test]
fn a_column_on_an_enum_stored_as_a_string_finds_a_value_by_the_name_of_its_variant() {
    let db = ArborDb::create_in_memory().unwrap();
    let table = db.open_table("t").unwrap();

    table.create_indexes::<Customer>("customers/*").unwrap();

    let w = table.write().unwrap();
    w.store("customers/ann", &customer("ann", Plan::Paid, Tier::Silver))
        .unwrap();
    w.store("customers/bob", &customer("bob", Plan::Free, Tier::Gold))
        .unwrap();

    let found = |index: &str, name: &str| w.find::<Customer>(index, &[Scalar::Str(String::from(name))]).unwrap();

    assert_eq!(found("by_plan", "paid"), [customer("ann", Plan::Paid, Tier::Silver)]);
    assert_eq!(found("by_plan", "free"), [customer("bob", Plan::Free, Tier::Gold)]);
    assert_eq!(found("by_tier", "gold"), [customer("bob", Plan::Free, Tier::Gold)]);
    assert!(w.find::<Customer>("by_tier", &[Scalar::Null]).unwrap().is_empty());
}

/// A reading of a sensor, of any type, indexed by its value:
/// the derive checks the column on the type parameter once the parameter is known.
#[derive(AData, Debug, PartialEq)]
#[arbor(index(name = "by_value", columns(value)))]
struct Reading<T> {
    sensor: String,
    value:  T,
}

#[test]
fn a_column_on_the_type_parameter_of_a_generic_struct_finds_a_value_by_the_scalar_it_holds() {
    let db = ArborDb::create_in_memory().unwrap();
    let counts = db.open_table("counts").unwrap();
    let labels = db.open_table("labels").unwrap();

    counts.create_indexes::<Reading<i64>>("*").unwrap();
    labels.create_indexes::<Reading<Option<String>>>("*").unwrap();

    let count = Reading {
        sensor: String::from("door"),
        value:  3,
    };
    let label = Reading {
        sensor: String::from("hall"),
        value:  Some(String::from("open")),
    };

    let w = counts.write().unwrap();
    w.store("door", &count).unwrap();
    assert_eq!(w.find::<Reading<i64>>("by_value", &[Scalar::I64(3)]).unwrap(), [count]);
    w.commit().unwrap();

    let w = labels.write().unwrap();
    w.store("hall", &label).unwrap();
    assert_eq!(
        w.find::<Reading<Option<String>>>("by_value", &[Scalar::Str(String::from("open"))])
            .unwrap(),
        [label]
    );
}

/// A typed key, written by hand: the `i64` that names a value of `T`, stored as a scalar, whatever `T`.
#[derive(Debug, PartialEq)]
struct Key<T> {
    id:      i64,
    _marker: PhantomData<fn() -> T>,
}

fn key<T>(id: i64) -> Key<T> {
    Key {
        id,
        _marker: PhantomData,
    }
}

impl<T> AData for Key<T> {
    type Mut<'t> = LeafMut<'t, i64>;
    type Ref<'t> = Leaf<'t, i64>;

    fn store<W: Writer>(&self, writer: &W, at: &VPath) -> AdbResult<()> {
        self.id.store(writer, at)
    }

    fn load<R: Reader>(reader: &R, at: &VPath) -> AdbResult<Self> {
        Ok(key(i64::load(reader, at)?))
    }
}

/// A folder indexed by the key of its parent, a folder too: the type of the column names the struct as `Self`,
/// which the derive checks in a constant outside the impls of the struct, where its name stands for `Self`.
#[derive(AData, Debug, PartialEq)]
#[arbor(index(name = "by_parent", columns(parent)))]
struct Folder {
    name:   String,
    parent: Key<Self>,
}

fn folder(name: &str, parent: i64) -> Folder {
    Folder {
        name:   name.into(),
        parent: key(parent),
    }
}

#[test]
fn a_column_on_a_field_whose_type_names_its_struct_as_self_finds_a_value_by_the_scalar_it_stores() {
    let db = ArborDb::create_in_memory().unwrap();
    let table = db.open_table("t").unwrap();

    table.create_indexes::<Folder>("folders/*").unwrap();

    let w = table.write().unwrap();
    w.store("folders/docs", &folder("docs", 1)).unwrap();
    w.store("folders/music", &folder("music", 2)).unwrap();

    let children = |parent: i64| w.find::<Folder>("by_parent", &[Scalar::I64(parent)]).unwrap();

    assert_eq!(children(1), [folder("docs", 1)]);
    assert_eq!(children(2), [folder("music", 2)]);
}

#[test]
fn each_index_or_column_that_the_derive_refuses_fails_to_compile_where_it_is_written() {
    // An index with no column, or named as another; a column on a field with no vnode of its own, or named twice,
    // or on a field whose type is never stored as a scalar other than `Null`;
    // and one that goes through a field to another that no struct stores there.
    trybuild::TestCases::new().compile_fail("tests/ui/index/*.rs");
}

#[test]
fn a_generic_struct_whose_column_its_parameter_refuses_fails_to_build_where_its_indexes_are_taken() {
    // A case that must pass has trybuild build the cases, as `cargo build` does, rather than check them:
    // a column on a field of a generic struct is refused once its type parameter is known,
    // which `cargo check` never evaluates.
    let cases = trybuild::TestCases::new();

    cases.pass("tests/ui/index/generic/scalar.rs");
    cases.compile_fail("tests/ui/index/generic/unscalar.rs");
    cases.compile_fail("tests/ui/index/generic/nested_fields.rs");
}

/// A contact whose `AIndexed` impl, written by hand, declares an index named `by_name`,
/// then two named `by_key`: the first one over `email`, the second one, unique, over `phone`,
/// which the derive refuses at compile time (`tests/ui/index/names.rs`).
struct Doubled;

impl AIndexed for Doubled {
    fn index_defs(pattern: &str) -> Vec<IndexDef> {
        let index = |name: &str, column: &str, unique| {
            IndexDef::new(
                String::from(name),
                String::from(pattern),
                vec![IndexColumn::asc(VPath::root().child_name(column))],
                unique,
            )
        };

        vec![
            index("by_name", "name", false),
            index("by_key", "email", false),
            index("by_key", "phone", true),
        ]
    }
}

#[test]
fn a_type_that_declares_two_indexes_of_one_name_is_refused_before_any_of_its_indexes_is_registered() {
    let db = ArborDb::create_in_memory().unwrap();
    let table = db.open_table("t").unwrap();
    let registrations: [fn(&Table, &str) -> AdbResult<()>; 2] =
        [Table::create_indexes::<Doubled>, Table::ensure_indexes::<Doubled>];

    // Neither registers the first `by_key` before it meets the second one, to refuse it (`create_indexes`)
    // or to take the first one for it, and leave the unique one unregistered (`ensure_indexes`):
    // each refuses the type, naming the index, and leaves the table without any index of it.
    for register in registrations {
        let refused = register(&table, "contacts/*").unwrap_err();

        assert_matches!(refused, AdbError::SchemaMismatch(message) if message.contains("'by_key' is declared twice"));
        assert!(!table.has_index("by_name").unwrap());
        assert!(!table.has_index("by_key").unwrap());
    }
}

/// A caller whose first index reads its email, at the alias `mail` too, so that the database records
/// that it requires `index-column-aliases` once it registers the index,
/// and whose second one, unique, reads its phone, which two callers may share.
#[derive(AData, Debug, Clone, PartialEq)]
#[arbor(index(name = "by_email", columns(email)))]
#[arbor(index(name = "by_phone", columns(phone), unique))]
struct Caller {
    #[arbor(alias = "mail")]
    email: String,
    phone: String,
}

fn caller(email: &str, phone: &str) -> Caller {
    Caller {
        email: email.into(),
        phone: phone.into(),
    }
}

/// The calls that register every index that `Caller` declares.
const CALLER_REGISTRATIONS: [fn(&Table, &str) -> AdbResult<()>; 2] =
    [Table::create_indexes::<Caller>, Table::ensure_indexes::<Caller>];

#[test]
fn a_type_whose_index_fails_to_back_fill_registers_none_of_its_indexes_nor_their_requirements() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("db.redb");
    let ann = caller("ann@example.io", "555-0100");

    {
        let db = ArborDb::create(&path).unwrap();
        let table = db.open_table("t").unwrap();

        // Two callers share a phone, which the unique index refuses.
        let w = table.write().unwrap();
        w.store("callers/ann", &ann).unwrap();
        w.store("callers/bob", &caller("bob@example.io", "555-0100")).unwrap();
        w.commit().unwrap();

        // Each call fails on the second index, and takes back the first one, registered and back-filled before it.
        for register in CALLER_REGISTRATIONS {
            let refused = register(&table, "callers/*").unwrap_err();

            assert_matches!(refused, AdbError::UniqueViolation { index } if index == "by_phone");
            assert!(!table.has_index("by_email").unwrap());
            assert!(!table.has_index("by_phone").unwrap());
        }
    }

    // Nor does either call leave the requirements that the registration of the first one records:
    // ArborDb 1.0.0 still opens the database.
    assert!(required_features(&path).is_empty());

    // Once the cause is gone, a call registers both, with the requirements.
    let bob = caller("bob@example.io", "555-0199");

    {
        let db = ArborDb::open(&path).unwrap();
        let table = db.open_table("t").unwrap();

        let w = table.write().unwrap();
        w.store("callers/bob", &bob).unwrap();
        w.commit().unwrap();

        table.create_indexes::<Caller>("callers/*").unwrap();

        let r = table.read().unwrap();
        assert_eq!(r.find::<Caller>("by_phone", &[]).unwrap(), [ann, bob.clone()]);
        assert_eq!(r.find::<Caller>("by_email", &[email("bob@example.io")]).unwrap(), [bob]);
    }

    assert_eq!(required_features(&path), [INDEX_COLUMN_ALIASES, INDEX_ENTRY_NAMES]);
}

#[test]
fn a_call_that_fails_leaves_the_indexes_it_found_as_they_are() {
    let db = ArborDb::create_in_memory().unwrap();
    let table = db.open_table("t").unwrap();
    let ann = caller("ann@example.io", "555-0100");
    let bob = caller("bob@example.io", "555-0100");

    let w = table.write().unwrap();
    w.store("callers/ann", &ann).unwrap();
    w.store("callers/bob", &bob).unwrap();
    w.commit().unwrap();

    // The first index of the type is there before the call, which takes back only what it registers.
    table.create_index(&Caller::index_defs("callers/*")[0]).unwrap();

    for register in CALLER_REGISTRATIONS {
        let refused = register(&table, "callers/*").unwrap_err();

        assert_matches!(refused, AdbError::UniqueViolation { index } if index == "by_phone");
        assert!(!table.has_index("by_phone").unwrap());

        let r = table.read().unwrap();
        assert_eq!(r.find::<Caller>("by_email", &[]).unwrap(), [ann.clone(), bob.clone()]);
    }
}

/// A caller whose `AIndexed` impl, written by hand, declares an index over its email,
/// then one with no column, which a table refuses to register.
struct Columnless;

impl AIndexed for Columnless {
    fn index_defs(pattern: &str) -> Vec<IndexDef> {
        let by_email = vec![IndexColumn::asc(VPath::root().child_name("email"))];

        vec![
            IndexDef::new(String::from("by_email"), String::from(pattern), by_email, false),
            IndexDef::new(String::from("by_nothing"), String::from(pattern), Vec::new(), false),
        ]
    }
}

#[test]
fn a_type_whose_index_the_table_refuses_registers_none_of_its_indexes() {
    let db = ArborDb::create_in_memory().unwrap();
    let table = db.open_table("t").unwrap();
    let registrations: [fn(&Table, &str) -> AdbResult<()>; 2] =
        [Table::create_indexes::<Columnless>, Table::ensure_indexes::<Columnless>];

    // Each call registers the first index, then refuses the second one, and so takes back the first one.
    for register in registrations {
        let refused = register(&table, "callers/*").unwrap_err();

        assert_matches!(refused, AdbError::SchemaMismatch(message) if message.contains("'by_nothing' has no column"));
        assert!(!table.has_index("by_email").unwrap());
        assert!(!table.has_index("by_nothing").unwrap());
    }
}

#[test]
fn a_type_that_declares_no_index_registers_and_drops_none() {
    let db = ArborDb::create_in_memory().unwrap();
    let table = db.open_table("t").unwrap();
    table.create_indexes::<Subscriber>("subscribers/*").unwrap();

    // `EarlySubscriber` declares none: each call leaves the indexes of the table as they are.
    table.create_indexes::<EarlySubscriber>("subscribers/*").unwrap();
    table.ensure_indexes::<EarlySubscriber>("subscribers/*").unwrap();
    assert_eq!(table.delete_indexes::<EarlySubscriber>().unwrap(), 0);

    assert!(table.has_index("by_email").unwrap());
}

#[test]
fn an_index_with_two_columns_at_one_path_is_refused_and_registers_nothing() {
    let db = ArborDb::create_in_memory().unwrap();
    let table = db.open_table("t").unwrap();
    let at = |name: &str| VPath::root().child_name(name);
    let index = |name: &str, columns| IndexDef::new(String::from(name), String::from("contacts/*"), columns, true);
    let twice = |message: &str| message.contains("in two columns: wherever a vnode stands there");

    // Whatever their directions and aliases, and wherever the second one stands among the columns,
    // the later one would order nothing, and only key each entry by the value at its path again.
    let repeated = [
        vec![IndexColumn::asc(at("email")), IndexColumn::desc(at("email"))],
        vec![
            IndexColumn::asc(at("email")),
            IndexColumn::asc(at("email")).with_alias(at("mail")),
        ],
        vec![
            IndexColumn::asc(at("city")),
            IndexColumn::asc(at("age")),
            IndexColumn::desc(at("city")),
        ],
    ];

    for columns in repeated {
        let def = index("by_twice", columns);

        for refused in [table.create_index(&def), table.ensure_index(&def)] {
            let refused = refused.unwrap_err();
            assert_matches!(&refused, AdbError::SchemaMismatch(message) if twice(message));
        }

        assert!(!table.has_index("by_twice").unwrap());
    }

    // Columns at paths of their own pass, though they share an alias, as two fields split from one may.
    let split = index(
        "by_split",
        vec![
            IndexColumn::asc(at("first")).with_alias(at("name")),
            IndexColumn::asc(at("last")).with_alias(at("name")),
        ],
    );

    table.create_index(&split).unwrap();
    assert_eq!(table.index_def("by_split").unwrap(), Some(split));

    // Under the name of an index already there, such a definition is refused as such, rather than as another schema;
    // `ensure_index` leaves the index there as it is, without a look at the definition.
    let by_email = index("by_email", vec![IndexColumn::asc(at("email"))]);
    table.create_index(&by_email).unwrap();

    let by_email_twice = index(
        "by_email",
        vec![IndexColumn::asc(at("email")), IndexColumn::desc(at("email"))],
    );
    let refused = table.create_index(&by_email_twice).unwrap_err();
    assert_matches!(&refused, AdbError::SchemaMismatch(message) if twice(message));

    table.ensure_index(&by_email_twice).unwrap();
    assert_eq!(table.index_def("by_email").unwrap(), Some(by_email));
}

#[test]
fn an_index_with_no_column_is_refused_and_registers_nothing() {
    let db = ArborDb::create_in_memory().unwrap();
    let table = db.open_table("t").unwrap();
    let index = |name: &str, unique| IndexDef::new(String::from(name), String::from("members/*"), Vec::new(), unique);
    let none = |message: &str| message.contains("has no column: it would key every entity by no value");

    // Unique or not, it would key every member by no value: it would order none of them,
    // and a unique one would admit a single member, whatever its age.
    for unique in [false, true] {
        let def = index("by_nothing", unique);

        for refused in [table.create_index(&def), table.ensure_index(&def)] {
            let refused = refused.unwrap_err();
            assert_matches!(&refused, AdbError::SchemaMismatch(message) if none(message));
        }

        assert!(!table.has_index("by_nothing").unwrap());
    }

    // With nothing registered, a second member is stored, whatever its age.
    let w = table.write().unwrap();
    w.store("members/ann", &member("ann", 30)).unwrap();
    w.store("members/bob", &member("bob", 40)).unwrap();
    w.commit().unwrap();

    // Under the name of an index already there, it is refused as such, rather than as another schema;
    // `ensure_index` leaves the index there as it is, without a look at the definition.
    table.create_index(&by_age("by_age", true)).unwrap();

    let refused = table.create_index(&index("by_age", true)).unwrap_err();
    assert_matches!(&refused, AdbError::SchemaMismatch(message) if none(message));

    table.ensure_index(&index("by_age", true)).unwrap();
    assert_eq!(table.index_def("by_age").unwrap(), Some(by_age("by_age", true)));
}

/// An index over the members that `pattern` selects, by age.
fn by_age_over(name: &str, pattern: &str) -> IndexDef {
    let age = IndexColumn::asc(VPath::root().child_name("age"));

    IndexDef::new(String::from(name), String::from(pattern), vec![age], false)
}

#[test]
fn an_index_whose_pattern_can_select_no_value_is_refused_and_registers_nothing() {
    let db = ArborDb::create_in_memory().unwrap();
    let table = db.open_table("t").unwrap();

    // The empty pattern selects the root of the table alone, and no path holds `.` nor `..` as a name.
    for pattern in ["", ".", "..", "./members/*", "staff/../members/*", "members/."] {
        let def = by_age_over("by_age", pattern);

        for refused in [
            table.create_index(&def),
            table.ensure_index(&def),
            table.create_indexes::<Member>(pattern),
            table.ensure_indexes::<Member>(pattern),
        ] {
            let refused = refused.unwrap_err();
            assert_matches!(
                refused,
                AdbError::InvalidPath(message) if message.starts_with("index 'by_age' has"),
                "'{pattern}'"
            );
        }

        assert!(!table.has_index("by_age").unwrap(), "'{pattern}'");
    }

    // No value is ever stored at the root. Any segment but these two steps may be the name of one,
    // even one that the text of a path cannot carry, which a path built name by name holds.
    let names = [".members", "...", "t[0]", "a*", "**"];

    {
        let w = table.write().unwrap();
        assert_matches!(w.store("", &member("ann", 30)), Err(AdbError::CannotAccess(_)));

        for name in names {
            w.store(APath::root().child_name(name), &member(name, 30)).unwrap();
        }

        w.commit().unwrap();
    }

    for name in names {
        table.create_index(&by_age_over("by_name", name)).unwrap();
        assert_eq!(
            table.read().unwrap().find::<Member>("by_name", &[]).unwrap(),
            [member(name, 30)]
        );
        assert!(table.delete_index("by_name").unwrap());
    }

    // Under the name of an index already there, such a pattern is refused as such, rather than as another schema;
    // `ensure_index` leaves the index there as it is, without a look at the definition.
    table.create_index(&by_age("by_age", true)).unwrap();
    assert_matches!(
        table.create_index(&by_age_over("by_age", "")),
        Err(AdbError::InvalidPath(_))
    );

    table.ensure_index(&by_age_over("by_age", "")).unwrap();
    assert_eq!(table.index_def("by_age").unwrap(), Some(by_age("by_age", true)));
}

/// A unique index over the tallies, whose one column reads the first of `paths`, else the others, its aliases, in turn.
fn by_first_of(paths: &[&str]) -> IndexDef {
    let mut paths = paths.iter().map(|path| VPath::parse(path).unwrap());
    let first = IndexColumn::asc(paths.next().unwrap());
    let column = paths.fold(first, IndexColumn::with_alias);

    IndexDef::new(String::from("by_total"), String::from("tallies/*"), vec![column], true)
}

#[test]
fn an_index_with_an_alias_that_its_column_would_never_read_is_refused_and_registers_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("db.redb");
    let unread = |message: &str| message.contains("would never read the alias");

    {
        let db = ArborDb::create(&path).unwrap();
        let table = db.open_table("t").unwrap();

        // Wherever a vnode stands at the last of these paths, one stands at a path that the column reads before it:
        // that path itself, one above it, or an earlier element of the same list.
        for paths in [
            &["total", "total"][..],
            &["total", "sum", "sum"],
            &["total", "stats", "stats/sum"],
            &["", "total"],
            &["totals[0]", "totals[1]"],
        ] {
            let def = by_first_of(paths);

            for refused in [table.create_index(&def), table.ensure_index(&def)] {
                let refused = refused.unwrap_err();
                assert_matches!(&refused, AdbError::SchemaMismatch(message) if unread(message), "{paths:?}");
            }

            assert!(!table.has_index("by_total").unwrap(), "{paths:?}");
        }
    }

    // Nor does the database require the feature that a column with an alias needs.
    assert!(required_features(&path).is_empty());

    // Under the name of an index already there, such an alias is refused as such, rather than as another schema;
    // `ensure_index` leaves the index there as it is, without a look at the definition.
    let db = ArborDb::open(&path).unwrap();
    let table = db.open_table("t").unwrap();
    table.create_index(&by_total_without_alias()).unwrap();

    let refused = table.create_index(&by_first_of(&["total", "total"])).unwrap_err();
    assert_matches!(&refused, AdbError::SchemaMismatch(message) if unread(message));

    table.ensure_index(&by_first_of(&["total", "total"])).unwrap();
    assert_eq!(table.index_def("by_total").unwrap(), Some(by_total_without_alias()));
}

#[test]
fn a_column_reads_an_alias_above_a_path_before_it_or_at_another_element_in_a_value_that_holds_no_such_path() {
    let db = ArborDb::create_in_memory().unwrap();
    let table = db.open_table("t").unwrap();

    // The path of the column, then its alias, and where a value holds its total, at the alias alone.
    for (paths, totals) in [
        (["stats/sum", "stats"], &["stats"][..]),
        (["totals[1]", "totals[0]"], &["totals[0]"]),
        (["totals[0]/x", "totals[1]/x"], &["totals[0]/y", "totals[1]/x"]),
    ] {
        let mut value = Value::Node(BTreeMap::new());
        for total in totals {
            assert!(value.set_value(*total, Value::Leaf(Scalar::I64(7))));
        }

        assert_eq!(value.get_value(paths[0]), None);
        table.create_index(&by_first_of(&paths)).unwrap();

        // The unique index reads the total there, rather than `Null`: a second value of the same total is a duplicate.
        let w = table.write().unwrap();
        w.store_value("tallies/a", &value).unwrap();
        assert_matches!(
            w.store_value("tallies/b", &value),
            Err(AdbError::UniqueViolation { .. }),
            "{paths:?}"
        );
        drop(w);

        assert!(table.delete_index("by_total").unwrap());
    }
}

/// A member whose indexes take names that no path has: the empty one, and one that a path would resolve to `by_age`.
#[derive(AData, Debug, Clone, PartialEq)]
#[arbor(index(name = "", columns(age)))]
#[arbor(index(name = "by_name/../by_age", columns(age desc)))]
struct Guest {
    handle: String,
    age:    i64,
}

#[test]
fn the_name_of_an_index_is_any_text_which_is_never_read_as_a_path() {
    let db = ArborDb::create_in_memory().unwrap();
    let table = db.open_table("t").unwrap();
    let names = ["by_age", "", " ", ".", "..", "*", "/", "a/b", "t[0]", "$index"];

    for name in names {
        table.create_index(&by_age(name, false)).unwrap();
    }

    let (ann, bob) = (member("ann", 30), member("bob", 40));

    {
        let w = table.write().unwrap();
        w.store("members/bob", &bob).unwrap();
        w.store("members/ann", &ann).unwrap();
        w.commit().unwrap();
    }

    // Each is an index of its own, which its name alone finds, queries and drops.
    for (at, name) in names.into_iter().enumerate() {
        assert_eq!(table.index_def(name).unwrap(), Some(by_age(name, false)), "{name:?}");
        assert_eq!(
            table.read().unwrap().find::<Member>(name, &[]).unwrap(),
            [ann.clone(), bob.clone()],
            "{name:?}"
        );

        assert!(table.delete_index(name).unwrap(), "{name:?}");
        for (later, name) in names.into_iter().enumerate() {
            assert_eq!(table.has_index(name).unwrap(), later > at, "{name:?}");
        }
    }

    // So it is for the indexes that a type declares.
    table.create_indexes::<Guest>("members/*").unwrap();
    assert!(!table.has_index("by_age").unwrap());

    let r = table.read().unwrap();
    let handles = |index: &str| {
        let guests = r.find::<Guest>(index, &[]).unwrap();

        guests.into_iter().map(|guest| guest.handle).collect::<Vec<_>>()
    };

    assert_eq!(handles(""), ["ann", "bob"]);
    assert_eq!(handles("by_name/../by_age"), ["bob", "ann"]);
    assert_eq!(table.delete_indexes::<Guest>().unwrap(), 2);
}

/// The shared index table, as the raw engine sees it.
const INDEX: TableDefinition<&[u8], &[u8]> = TableDefinition::new("$index");

/// The reserved metadata table, as the raw engine sees it.
const METADATA: TableDefinition<&str, &[u8]> = TableDefinition::new("$metadata");

/// The `$metadata` key listing the features a reader must understand.
const REQUIREMENTS: &str = "requirements";

/// The feature a database requires once a unique index keeps a `Null` distinct.
const UNIQUE_NULLS_DISTINCT: &str = "unique-nulls-distinct";

/// The feature a database requires once it registers a unique index whose `Null`s
/// are not distinct.
const UNIQUE_NULLS_NOT_DISTINCT: &str = "unique-nulls-not-distinct";

/// The feature a database requires once it registers an index with a column that reads aliases.
const INDEX_COLUMN_ALIASES: &str = "index-column-aliases";

/// The feature a database requires once it registers an index, whose rows hold the names that lead to their entities.
const INDEX_ENTRY_NAMES: &str = "index-entry-names";

/// The features the database file at `path` requires a reader to understand: a
/// `u32` count, then that many length-prefixed names.
fn required_features(path: &Path) -> Vec<String> {
    let db = Database::open(path).unwrap();
    let txn = db.begin_read().unwrap();
    let meta = txn.open_table(METADATA).unwrap();

    let Some(record) = meta.get(REQUIREMENTS).unwrap() else {
        return Vec::new();
    };

    let bytes = record.value();
    let u32_at = |at: usize| u32::from_be_bytes(bytes[at..at + 4].try_into().unwrap()) as usize;

    let mut names = Vec::new();
    let mut at = 4;
    for _ in 0..u32_at(0) {
        let len = u32_at(at);
        names.push(String::from_utf8(bytes[at + 4..at + 4 + len].to_vec()).unwrap());
        at += 4 + len;
    }

    names
}

/// Records `features` as what the database file at `path` requires a reader to
/// understand, replacing the record, as a release that knows them would.
fn record_required_features(path: &Path, features: &[&str]) {
    let mut record = (features.len() as u32).to_be_bytes().to_vec();
    for feature in features {
        record.extend_from_slice(&(feature.len() as u32).to_be_bytes());
        record.extend_from_slice(feature.as_bytes());
    }

    let db = Database::open(path).unwrap();
    let txn = db.begin_write().unwrap();
    txn.open_table(METADATA)
        .unwrap()
        .insert(REQUIREMENTS, record.as_slice())
        .unwrap();
    txn.commit().unwrap();
}

#[test]
fn only_a_null_kept_distinct_makes_the_database_require_its_feature() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("db.redb");

    {
        let db = ArborDb::create(&path).unwrap();
        let table = db.open_table("t").unwrap();
        table.create_indexes::<Subscriber>("subscribers/*").unwrap();

        // Every release keys the entry of a present value the same way.
        let w = table.write().unwrap();
        w.store("subscribers/alice", &subscriber("alice", Some("alice@example.io")))
            .unwrap();
        w.commit().unwrap();

        // A `Null` kept distinct by a transaction that never commits leaves no trace.
        let w = table.write().unwrap();
        w.store("subscribers/bob", &subscriber("bob", None)).unwrap();
    }

    assert_eq!(required_features(&path), [INDEX_ENTRY_NAMES]);

    {
        let db = ArborDb::open(&path).unwrap();
        let table = db.open_table("t").unwrap();

        // The first commit keeping a `Null` distinct records the feature ...
        let w = table.write().unwrap();
        w.store("subscribers/bob", &subscriber("bob", None)).unwrap();
        w.commit().unwrap();

        // ... and a later one leaves the record as it is.
        let w = table.write().unwrap();
        w.store("subscribers/carol", &subscriber("carol", None)).unwrap();
        w.commit().unwrap();
    }

    assert_eq!(required_features(&path), [INDEX_ENTRY_NAMES, UNIQUE_NULLS_DISTINCT]);

    // This build understands the feature, so it still opens the file.
    let db = ArborDb::open(&path).unwrap();
    let r = db.open_table("t").unwrap().read().unwrap();
    assert_eq!(names(r.find("by_email", &[Scalar::Null]).unwrap()), ["bob", "carol"]);
}

#[test]
fn a_back_fill_keeping_a_null_distinct_records_the_feature() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("db.redb");

    {
        let db = ArborDb::create(&path).unwrap();
        let table = db.open_table("t").unwrap();

        let w = table.write().unwrap();
        w.store("subscribers/alice", &early_subscriber("alice")).unwrap();
        w.commit().unwrap();

        // The back-fill indexes alice under a `Null` kept distinct, and commits the
        // record with the registration.
        table.create_indexes::<Subscriber>("subscribers/*").unwrap();
    }

    assert_eq!(required_features(&path), [INDEX_ENTRY_NAMES, UNIQUE_NULLS_DISTINCT]);
}

#[test]
fn registering_an_index_whose_nulls_are_not_distinct_records_its_feature() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("db.redb");

    {
        let db = ArborDb::create(&path).unwrap();
        let table = db.open_table("t").unwrap();
        table.create_indexes::<StrictSubscriber>("subscribers/*").unwrap();

        // Its `Null`s collide, so their entry is keyed like any other tuple's.
        let w = table.write().unwrap();
        w.store("subscribers/alice", &strict_subscriber("alice", None)).unwrap();
        w.commit().unwrap();
    }

    assert_eq!(required_features(&path), [UNIQUE_NULLS_NOT_DISTINCT, INDEX_ENTRY_NAMES]);

    // This build understands the feature, so it still opens the file, setting intact.
    let db = ArborDb::open(&path).unwrap();
    let table = db.open_table("t").unwrap();
    assert_eq!(
        table.index_def("by_email").unwrap().map(|def| def.nulls()),
        Some(Nulls::NotDistinct),
    );
}

#[test]
fn registering_an_index_with_a_column_that_reads_aliases_records_its_feature() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("db.redb");

    {
        let db = ArborDb::create(&path).unwrap();
        let table = db.open_table("t").unwrap();

        // An index none of whose columns reads an alias needs no such feature.
        table.create_indexes::<Member>("members/*").unwrap();

        let w = table.write().unwrap();
        w.store("members/ann", &member("ann", 30)).unwrap();
        w.store_value("tallies/old", &stored_tally("old", &[("sum", 7)]))
            .unwrap();
        w.commit().unwrap();
    }

    assert_eq!(required_features(&path), [INDEX_ENTRY_NAMES]);

    {
        let db = ArborDb::open(&path).unwrap();
        let table = db.open_table("t").unwrap();
        table.create_indexes::<Tally>("tallies/*").unwrap();
    }

    assert_eq!(required_features(&path), [INDEX_ENTRY_NAMES, INDEX_COLUMN_ALIASES]);

    // This build understands the feature, so it still opens the file, aliases intact:
    // declaring the type again is a no-op, and the back-filled entry still answers a query.
    let db = ArborDb::open(&path).unwrap();
    let table = db.open_table("t").unwrap();
    assert_eq!(
        table
            .index_def("by_total")
            .unwrap()
            .map(|def| def.columns()[0].aliases().to_vec()),
        Some(vec![VPath::root().child_name("sum")]),
    );

    table.create_indexes::<Tally>("tallies/*").unwrap();
    table.create_indexes::<Member>("members/*").unwrap();

    let r = table.read().unwrap();
    assert_eq!(
        r.find::<Tally>("by_total", &[Scalar::I64(7)]).unwrap(),
        [tally("old", 7)]
    );
    assert_eq!(
        r.find::<Member>("by_age", &[Scalar::I64(30)]).unwrap(),
        [member("ann", 30)]
    );
}

#[test]
fn a_database_requiring_a_feature_this_build_lacks_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("db.redb");
    drop(ArborDb::create(&path).unwrap());

    // ArborDb 1.0.0 lacks every index feature as this build lacks a feature of a
    // later release: it refuses the file the same way.
    record_required_features(
        &path,
        &[
            UNIQUE_NULLS_DISTINCT,
            UNIQUE_NULLS_NOT_DISTINCT,
            INDEX_COLUMN_ALIASES,
            INDEX_ENTRY_NAMES,
            "a-later-feature",
        ],
    );

    assert_matches!(
        ArborDb::open(&path).map(drop),
        Err(AdbError::FeatureRequired { feature }) if feature == "a-later-feature"
    );
}

/// Recasts the one index of the database file at `path`, a unique one, into the form ArborDb 1.0.0 gave it:
/// no row holds the names that lead to its entity, and every entry keyed by its tuple *and* its entity —
/// the form a tuple holding a `Null` takes — goes to the key that release wrote for every unique tuple,
/// the one without the trailing entity, which stays in the value.
/// It also drops the requirements that release never recorded, leaving the file as that release would have.
fn recast_as_legacy(path: &Path) {
    older_indexes::forget_names(path, &[true]);
    record_required_features(path, &[]);

    let db = Database::open(path).unwrap();
    let txn = db.begin_write().unwrap();
    {
        let mut index = txn.open_table(INDEX).unwrap();

        let entries = index
            .iter()
            .unwrap()
            .map(|item| {
                let (key, value) = item.unwrap();
                (key.value().to_vec(), value.value().to_vec())
            })
            .filter(|(key, value)| value.len() == 16 && key.ends_with(value))
            .collect::<Vec<_>>();

        assert!(!entries.is_empty(), "no unique entry holding a `Null` to recast");

        for (key, value) in entries {
            index.remove(key.as_slice()).unwrap();
            index.insert(&key[..key.len() - 16], value.as_slice()).unwrap();
        }
    }
    txn.commit().unwrap();
}

#[test]
fn a_null_entry_left_by_an_earlier_release_upgrades_in_place() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("db.redb");

    {
        let db = ArborDb::create(&path).unwrap();
        let table = db.open_table("t").unwrap();
        table.create_indexes::<Subscriber>("subscribers/*").unwrap();

        let w = table.write().unwrap();
        w.store("subscribers/alice", &subscriber("alice", None)).unwrap();
        w.commit().unwrap();
    }

    // alice's entry now reads `by_email · Null → alice`, as 1.0.0 wrote it, and the
    // file requires no feature, as 1.0.0 left it.
    recast_as_legacy(&path);
    assert!(required_features(&path).is_empty());

    {
        let db = ArborDb::open(&path).unwrap();
        let table = db.open_table("t").unwrap();
        let w = table.write().unwrap();

        // The legacy entry still answers a query, yet no longer blocks a second `None`.
        assert_eq!(names(w.find("by_email", &[Scalar::Null]).unwrap()), ["alice"]);
        w.store("subscribers/bob", &subscriber("bob", None)).unwrap();
        assert_eq!(names(w.find("by_email", &[Scalar::Null]).unwrap()), ["alice", "bob"]);

        // Re-indexing bob leaves the legacy entry in place: it is alice's, not his.
        w.store("subscribers/bob", &subscriber("bob", Some("bob@example.io")))
            .unwrap();
        assert_eq!(names(w.find("by_email", &[Scalar::Null]).unwrap()), ["alice"]);

        // Re-indexing alice purges it, so no stale `Null` entry outlives her change.
        w.store("subscribers/alice", &subscriber("alice", Some("alice@example.io")))
            .unwrap();
        assert!(w.find::<Subscriber>("by_email", &[Scalar::Null]).unwrap().is_empty());
        assert_eq!(names(w.find("by_email", &[]).unwrap()), ["alice", "bob"]);
        w.commit().unwrap();
    }

    // bob's `Null`, kept distinct for a while, made the file require the feature.
    assert_eq!(required_features(&path), [UNIQUE_NULLS_DISTINCT]);
}

/// The `$metadata` key of the index registry.
const REGISTRY: &str = "index_registry";

/// Rewrites, in the index registry of the database file at `path`, the first run of bytes `from` as `to`,
/// as a release that took a definition this one refuses would have registered it.
fn recast_registry(path: &Path, from: &[u8], to: &[u8]) {
    let db = Database::open(path).unwrap();
    let txn = db.begin_write().unwrap();
    {
        let mut meta = txn.open_table(METADATA).unwrap();
        let mut registry = meta.get(REGISTRY).unwrap().unwrap().value().to_vec();

        let at = registry.windows(from.len()).position(|bytes| bytes == from).unwrap();
        registry.splice(at..at + from.len(), to.iter().copied());
        meta.insert(REGISTRY, registry.as_slice()).unwrap();
    }
    txn.commit().unwrap();
}

/// Rewrites, in the index registry of the database file at `path`, the text `from` as `to`,
/// as a release that took a definition this one refuses would have registered it:
/// the pattern of an index and the path of each of its columns are recorded as their text, after its length.
fn recast_text(path: &Path, from: &str, to: &str) {
    let recorded = |text: &str| [&(text.len() as u32).to_be_bytes()[..], text.as_bytes()].concat();

    recast_registry(path, &recorded(from), &recorded(to));
}

#[test]
fn an_index_registered_with_two_columns_at_one_path_stays_as_it_is_until_created_again() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("db.redb");
    let eng = || Scalar::Str(String::from("eng"));

    {
        let db = ArborDb::create(&path).unwrap();
        db.open_table("t").unwrap().create_indexes::<Seat>("seats/*").unwrap();
    }

    // `by_team_handle` now reads `team` in its two columns, as a release that took `columns(team, team)` registered it.
    recast_text(&path, "handle", "team");

    let db = ArborDb::open(&path).unwrap();
    let table = db.open_table("t").unwrap();
    let recast = table.index_def("by_team_handle").unwrap().unwrap();
    let paths = recast
        .columns()
        .iter()
        .map(|column| column.path().to_string())
        .collect::<Vec<_>>();
    assert_eq!(paths, ["team", "team"]);

    // It still keeps its entries, under the team alone: a second seat in a team is refused, whatever its handle.
    {
        let w = table.write().unwrap();
        w.store("seats/1", &seat("eng", Some("lead"))).unwrap();
        assert_matches!(
            w.store("seats/2", &seat("eng", Some("dev"))),
            Err(AdbError::UniqueViolation { .. })
        );

        assert_eq!(
            w.find::<Seat>("by_team_handle", &[eng(), eng()]).unwrap(),
            [seat("eng", Some("lead"))]
        );
        w.commit().unwrap();
    }

    // Declared again on `team` then `handle`, it is another schema, which `create_indexes` refuses,
    // and `ensure_indexes` keeps as it is; `create_index` refuses the definition it holds as such.
    assert_matches!(
        table.create_indexes::<Seat>("seats/*"),
        Err(AdbError::SchemaMismatch(message)) if message.contains("already exists with a different definition")
    );

    table.ensure_indexes::<Seat>("seats/*").unwrap();
    assert_eq!(table.index_def("by_team_handle").unwrap(), Some(recast.clone()));

    assert_matches!(
        table.create_index(&recast),
        Err(AdbError::SchemaMismatch(message)) if message.contains("reads the path 'team' in two columns")
    );

    // Deleted and created again, it reads the handle: a second seat in a team is no duplicate.
    assert!(table.delete_index("by_team_handle").unwrap());
    table.create_indexes::<Seat>("seats/*").unwrap();

    let w = table.write().unwrap();
    w.store("seats/2", &seat("eng", Some("dev"))).unwrap();
    assert_eq!(
        w.find::<Seat>("by_team_handle", &[eng()]).unwrap(),
        [seat("eng", Some("dev")), seat("eng", Some("lead"))],
    );
    w.commit().unwrap();
}

/// Rewrites, in the index registry of the database file at `path`, the one column of an index, ascending at `column`,
/// as none, as a release that let an index have no column would have registered it:
/// the count of its columns comes before them, each one its path, as its text after its length, then its direction.
fn recast_without_columns(path: &Path, column: &str) {
    /// The direction byte of an ascending column that reads no alias.
    const ASC: u8 = 0;

    let one = [
        &1u32.to_be_bytes()[..],
        &(column.len() as u32).to_be_bytes(),
        column.as_bytes(),
        &[ASC],
    ]
    .concat();

    recast_registry(path, &one, &0u32.to_be_bytes());
}

#[test]
fn an_index_registered_with_no_column_stays_as_it_is_until_deleted() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("db.redb");

    {
        let db = ArborDb::create(&path).unwrap();
        let table = db.open_table("t").unwrap();
        table.create_index(&by_age("by_age", true)).unwrap();
    }

    // `by_age` now has no column, as a release that took an `IndexDef` with none registered it.
    recast_without_columns(&path, "age");

    let db = ArborDb::open(&path).unwrap();
    let table = db.open_table("t").unwrap();
    let recast = table.index_def("by_age").unwrap().unwrap();
    assert!(recast.columns().is_empty());

    // It still keeps its entries, under no value: it admits a single member, whatever its age.
    {
        let w = table.write().unwrap();
        w.store("members/ann", &member("ann", 30)).unwrap();
        assert_matches!(
            w.store("members/bob", &member("bob", 40)),
            Err(AdbError::UniqueViolation { .. })
        );

        assert_eq!(w.find::<Member>("by_age", &[]).unwrap(), [member("ann", 30)]);
        w.commit().unwrap();
    }

    // Given its column again, it is another schema, which `create_index` refuses, and `ensure_index` keeps as it is;
    // `create_index` refuses the definition it holds as such.
    assert_matches!(
        table.create_index(&by_age("by_age", true)),
        Err(AdbError::SchemaMismatch(message)) if message.contains("already exists with a different definition")
    );

    table.ensure_index(&by_age("by_age", true)).unwrap();
    assert_eq!(table.index_def("by_age").unwrap(), Some(recast.clone()));

    assert_matches!(
        table.create_index(&recast),
        Err(AdbError::SchemaMismatch(message)) if message.contains("index 'by_age' has no column")
    );

    // Deleted and created with its column, it orders the members by age: a second one is no duplicate.
    assert!(table.delete_index("by_age").unwrap());
    table.create_index(&by_age("by_age", true)).unwrap();

    let w = table.write().unwrap();
    w.store("members/bob", &member("bob", 40)).unwrap();
    assert_eq!(
        w.find::<Member>("by_age", &[]).unwrap(),
        [member("ann", 30), member("bob", 40)],
    );
    w.commit().unwrap();
}

#[test]
fn an_index_registered_with_a_pattern_that_can_select_no_value_stays_as_it_is_until_deleted() {
    for pattern in ["", "staff/../members/*"] {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("db.redb");

        {
            let db = ArborDb::create(&path).unwrap();
            let table = db.open_table("t").unwrap();
            table.create_index(&by_age("by_age", true)).unwrap();
        }

        // `by_age` now has that pattern, as a release that took it registered the index.
        recast_text(&path, "members/*", pattern);

        let db = ArborDb::open(&path).unwrap();
        let table = db.open_table("t").unwrap();
        let recast = table.index_def("by_age").unwrap().unwrap();
        assert_eq!(recast.pattern(), pattern);

        // Its table still takes every write, each of which parses the pattern:
        // the index, though unique, refuses none, and finds no member.
        {
            let w = table.write().unwrap();
            w.store("members/ann", &member("ann", 30)).unwrap();
            w.store("members/bob", &member("bob", 30)).unwrap();

            {
                let bob: ArborMemberMut<'_> = w.fetch_mut("members/bob").unwrap().unwrap();
                bob.age_mut().set(&40).unwrap();
            }

            w.cp("members/bob", "members/dan").unwrap();
            w.mv("members/dan", "members/eve").unwrap();
            assert!(w.rm("members/eve").unwrap());

            assert!(w.find::<Member>("by_age", &[]).unwrap().is_empty());
            w.commit().unwrap();
        }

        // Given a pattern that selects the members, it is another schema, which `create_index` refuses,
        // and `ensure_index` keeps as it is; `create_index` refuses the definition it holds as such.
        assert_matches!(
            table.create_index(&by_age("by_age", true)),
            Err(AdbError::SchemaMismatch(message)) if message.contains("already exists with a different definition")
        );

        table.ensure_index(&by_age("by_age", true)).unwrap();
        assert_eq!(table.index_def("by_age").unwrap(), Some(recast.clone()));
        assert_matches!(table.create_index(&recast), Err(AdbError::InvalidPath(_)));

        // Deleted and created with that pattern, it finds them.
        assert!(table.delete_index("by_age").unwrap());
        table.create_index(&by_age("by_age", true)).unwrap();
        assert_eq!(
            table.read().unwrap().find::<Member>("by_age", &[]).unwrap(),
            [member("ann", 30), member("bob", 40)],
        );
    }
}
