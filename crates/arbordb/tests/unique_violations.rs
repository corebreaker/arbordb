//! A write that a unique index refuses writes nothing.
//!
//! A mutation of an indexed table takes the entries of the entities it affects out of the indexes, applies its change,
//! then puts in the entries the new state implies. A unique index refuses an entry whose columns already map to another
//! entity, with [`UniqueViolation`](AdbError::UniqueViolation): the call then takes its change back, with the entries
//! it took out, so that its transaction reads as before it, and goes on.
//! A mutation that fails on its own, where a unique index may refuse it, is taken back the same way.
//! Whatever the transaction commits, every entity it holds is indexed, and no two hold the same unique key.
//!
//! An operation of a mutable accessor that stores a whole value — a map entry inserted, an option or a document set,
//! a value pushed onto a list — is one mutation, whatever the shape of the value: a refusal takes it back whole.
//! So is a value stored with [`access::store`](arbordb::access::store()) through the writer of an accessor
//! of the caller's own: the index judges the value it lands, never one of the states it goes through.

use std::{assert_matches, collections::BTreeMap, fmt::Debug, sync::Arc};

use arbordb::{
    access::{self, Writer},
    data::{AData, AIdentifiable, AMut, DocumentMut, LeafMut, MapMut, OptMut, Scalar, SeqMut},
    entry::Entry,
    index::{IndexColumn, IndexDef, Nulls},
    path::VPath,
    AdbError,
    AdbResult,
    ArborDb,
    Table,
    Value,
};

/// A user: an id, which tells users apart, and an age, which the index keys.
type User = BTreeMap<String, i64>;

/// A team: its members, in order. The index of the teams keys the age of the first, who leads it.
type Team = BTreeMap<String, Vec<User>>;

/// A user identified by `id`, aged `age`.
fn user(id: i64, age: i64) -> User {
    BTreeMap::from([(String::from("id"), id), (String::from("age"), age)])
}

/// A user identified by `id`, with no age.
fn ageless(id: i64) -> User {
    BTreeMap::from([(String::from("id"), id)])
}

/// The dynamic value that `user` is stored as.
fn dynamic(user: User) -> Value {
    let fields = user.into_iter().map(|(name, n)| (name, Value::Leaf(Scalar::I64(n))));

    Value::Node(fields.collect())
}

/// A team whose members are `members`.
fn team(members: Vec<User>) -> Team {
    BTreeMap::from([(String::from("members"), members)])
}

/// The unique index `by_age` over the entities `pattern` selects.
fn by_age(pattern: &str) -> IndexDef {
    IndexDef::new(
        String::from("by_age"),
        String::from(pattern),
        vec![IndexColumn::asc(VPath::root().child_name("age"))],
        true,
    )
}

/// The unique index `by_lead_age` over the teams under `teams`, keyed by the age of each team's first member.
fn by_lead_age() -> IndexDef {
    let lead_age = VPath::root().child_name("members").child_index(0).child_name("age");

    IndexDef::new(
        String::from("by_lead_age"),
        String::from("teams/*"),
        vec![IndexColumn::asc(lead_age)],
        true,
    )
}

/// A point: the index of the points keys its two coordinates together.
type Point = BTreeMap<String, i64>;

/// A value holding the one list `xs`: the index of the lists keys its first element.
type Lists = BTreeMap<String, Vec<i64>>;

/// The point `(x, y)`.
fn point(x: i64, y: i64) -> Point {
    BTreeMap::from([(String::from("x"), x), (String::from("y"), y)])
}

/// A value holding the one list `xs`, of `elements`.
fn xs(elements: &[i64]) -> Lists {
    BTreeMap::from([(String::from("xs"), elements.to_vec())])
}

/// The unique index `by_xy` over the points under `points`, keyed by their two coordinates.
fn by_xy() -> IndexDef {
    IndexDef::new(
        String::from("by_xy"),
        String::from("points/*"),
        vec![
            IndexColumn::asc(VPath::root().child_name("x")),
            IndexColumn::asc(VPath::root().child_name("y")),
        ],
        true,
    )
}

/// The unique index `by_first` over the lists under `lists`, keyed by their first element,
/// with its `Null`s not distinct: one list only may be empty.
fn by_first() -> IndexDef {
    IndexDef::new(
        String::from("by_first"),
        String::from("lists/*"),
        vec![IndexColumn::asc(VPath::root().child_name("xs").child_index(0))],
        true,
    )
    .with_nulls(Nulls::NotDistinct)
}

/// A mutable accessor of the caller's own, which keeps the writer `fetch_mut` opens it on.
struct Raw<'t> {
    /// The writer of the accessor, the cursor of `fetch_mut`.
    writer: Arc<dyn Writer + 't>,
    /// The path the accessor was opened at, the root of the value.
    base:   VPath,
}

impl AIdentifiable for Raw<'_> {
    fn path(&self) -> &VPath {
        &self.base
    }
}

impl<'t> AMut<'t> for Raw<'t> {
    fn open(writer: Arc<dyn Writer + 't>, base: VPath) -> Self {
        Self {
            writer,
            base,
        }
    }
}

/// Asserts that `result` failed because the unique index `name` refused it.
#[track_caller]
fn assert_refused_by<T: Debug>(name: &str, result: AdbResult<T>) {
    match result {
        Err(AdbError::UniqueViolation {
            index,
        }) if index == name => {}
        other => panic!("expected a refusal of `{name}`, got {other:?}"),
    }
}

/// Asserts that `result` failed because the unique index `by_age` refused it.
#[track_caller]
fn assert_refused<T: Debug>(result: AdbResult<T>) {
    assert_refused_by("by_age", result);
}

/// The names of `entries`, the children of a directory as `ls` lists them.
fn names(entries: Vec<Entry>) -> Vec<String> {
    entries.into_iter().map(|entry| entry.name().to_string()).collect()
}

/// Commits `alice` and `bob` under `users`, indexed, and `dup` under `staging`, which no index covers,
/// with the age of `alice`; and under `batch`, which no index covers either, `x` and `y`, of one age.
fn seed(table: &Table) {
    let w = table.write().unwrap();
    w.store("users/alice", &user(1, 30)).unwrap();
    w.store("users/bob", &user(2, 40)).unwrap();
    w.store("staging/dup", &user(3, 30)).unwrap();
    w.store("batch/x", &user(4, 50)).unwrap();
    w.store("batch/y", &user(5, 50)).unwrap();
    w.commit().unwrap();
}

/// Stores, overwrites, copies and moves values whose age another user holds, and writes it through an accessor,
/// before and after a write that succeeds: each call is refused and changes nothing,
/// and the transaction commits what it wrote besides.
fn write_duplicate_ages(table: &Table) {
    seed(table);

    let w = table.write().unwrap();

    // A new entity, and an existing one overwritten.
    assert_refused(w.store("users/carol", &user(3, 30)));
    assert!(!w.exists("users/carol").unwrap());

    assert_refused(w.store("users/bob", &user(2, 30)));
    assert_eq!(w.load::<User>("users/bob").unwrap(), Some(user(2, 40)));

    // A copy and a move into the index, the move onto an existing entity, which it would replace.
    assert_refused(w.cp("staging/dup", "users/dup"));
    assert_refused(w.mv("staging/dup", "users/dup"));
    assert_refused(w.mv("staging/dup", "users/bob"));
    assert!(!w.exists("users/dup").unwrap());
    assert_eq!(w.load::<User>("staging/dup").unwrap(), Some(user(3, 30)));
    assert_eq!(w.load::<User>("users/bob").unwrap(), Some(user(2, 40)));

    // A copy replacing the whole directory with two entities of one age, which refuse each other.
    assert_refused(w.cp("batch", "users"));
    assert_eq!(names(w.ls("users").unwrap()), ["alice", "bob"]);

    // A write through a mutable accessor, which goes on writing.
    {
        let bob: MapMut<'_, i64> = w.fetch_mut("users/bob").unwrap().unwrap();
        let age: LeafMut<'_, i64> = bob.get("age").unwrap().unwrap();

        assert_refused(age.set(&30));
        assert_eq!(age.get().unwrap(), 40);

        age.set(&41).unwrap();

        // A write refused after one that succeeded takes back only its own: the value keeps what that one wrote.
        assert_refused(age.set(&30));
        assert_eq!(age.get().unwrap(), 41);
    }

    // Every entity is still indexed, each under its own age.
    assert_eq!(w.find::<User>("by_age", &[]).unwrap(), [user(1, 30), user(2, 41)]);

    // The transaction goes on, and commits what it wrote besides.
    w.store("users/carol", &user(3, 35)).unwrap();
    w.commit().unwrap();

    let r = table.read().unwrap();
    assert_eq!(names(r.ls("users").unwrap()), ["alice", "bob", "carol"]);
    assert_eq!(r.load::<User>("staging/dup").unwrap(), Some(user(3, 30)));
    assert_eq!(
        r.find::<User>("by_age", &[]).unwrap(),
        [user(1, 30), user(3, 35), user(2, 41)]
    );
}

/// Writes through mutable accessors, each in an operation that stores a whole value, ages that another entity holds:
/// a map entry inserted and an option set where an age was, a user set whole in place of another,
/// a user pushed onto an empty list of members, and a user set into the option that leads one.
/// A user is a map, so storing one takes several writes of a cursor, which the operation makes one:
/// the refusal takes it back whole, and the transaction commits what it wrote besides.
fn write_duplicate_ages_through_accessors(table: &Table) {
    seed(table);

    {
        let w = table.write().unwrap();
        w.store("teams/red", &team(vec![user(1, 30)])).unwrap();
        w.store("teams/green", &team(vec![user(6, 35), user(7, 36)])).unwrap();
        w.store("teams/blue", &team(Vec::new())).unwrap();
        w.commit().unwrap();
    }

    let w = table.write().unwrap();
    {
        // `bob` keeps his age, and his entry.
        let bob: MapMut<'_, i64> = w.fetch_mut("users/bob").unwrap().unwrap();
        let optional: MapMut<'_, Option<i64>> = w.fetch_mut("users/bob").unwrap().unwrap();
        let age: OptMut<'_, i64> = optional.get("age").unwrap().unwrap();
        let document: DocumentMut<'_> = w.fetch_mut("users/bob").unwrap().unwrap();

        assert_refused(bob.insert("age", &30));
        assert_refused(age.set(Some(&30)));
        assert_refused(document.set(&dynamic(user(2, 30))));
        assert_eq!(w.load::<User>("users/bob").unwrap(), Some(user(2, 40)));
        assert_eq!(w.find::<User>("by_age", &[]).unwrap(), [user(1, 30), user(2, 40)]);

        // Each team keeps its members, its lead in the lead's place, and its entry: `blue`, with no lead, first.
        let blue: MapMut<'_, Vec<User>> = w.fetch_mut("teams/blue").unwrap().unwrap();
        let members: SeqMut<'_, User> = blue.get("members").unwrap().unwrap();
        let green: MapMut<'_, Vec<Option<User>>> = w.fetch_mut("teams/green").unwrap().unwrap();
        let lead: OptMut<'_, User> = green.get("members").unwrap().unwrap().get(0).unwrap().unwrap();

        assert_refused_by("by_lead_age", members.push(&user(2, 30)));
        assert_refused_by("by_lead_age", lead.set(Some(&user(2, 30))));
        assert_eq!(w.load::<Team>("teams/blue").unwrap(), Some(team(Vec::new())));
        assert_eq!(
            w.load::<Team>("teams/green").unwrap(),
            Some(team(vec![user(6, 35), user(7, 36)]))
        );
        assert_eq!(
            w.find::<Team>("by_lead_age", &[]).unwrap(),
            [
                team(Vec::new()),
                team(vec![user(1, 30)]),
                team(vec![user(6, 35), user(7, 36)])
            ]
        );

        // The accessors go on writing: a lead set in place keeps the members after it.
        document.set(&dynamic(user(2, 39))).unwrap();
        assert_eq!(w.find::<User>("by_age", &[]).unwrap(), [user(1, 30), user(2, 39)]);
        bob.insert("age", &41).unwrap();
        blue.insert("members", &vec![user(2, 31)]).unwrap();
        lead.set(Some(&user(8, 37))).unwrap();
    }

    w.commit().unwrap();

    let r = table.read().unwrap();
    assert_eq!(r.load::<User>("users/bob").unwrap(), Some(user(2, 41)));
    assert_eq!(r.load::<Team>("teams/blue").unwrap(), Some(team(vec![user(2, 31)])));
    assert_eq!(
        r.load::<Team>("teams/green").unwrap(),
        Some(team(vec![user(8, 37), user(7, 36)]))
    );
    assert_eq!(r.find::<User>("by_age", &[]).unwrap(), [user(1, 30), user(2, 41)]);
    assert_eq!(
        r.find::<Team>("by_lead_age", &[]).unwrap(),
        [
            team(vec![user(1, 30)]),
            team(vec![user(2, 31)]),
            team(vec![user(8, 37), user(7, 36)])
        ]
    );
}

/// Stores values through accessors of the caller's own with `access::store`, in one write each:
/// a point whose key no other point holds, though it shares a coordinate with one, lands,
/// and one whose key another point holds is refused whole; a list stored over a longer one, which clears it first,
/// lands, though it is empty in between, beside an empty list. The transaction commits what landed.
fn store_whole_values_through_accessors(table: &Table) {
    {
        let w = table.write().unwrap();
        w.store("points/a", &point(1, 2)).unwrap();
        w.store("points/b", &point(3, 2)).unwrap();
        w.store("points/c", &point(7, 6)).unwrap();
        w.store("lists/a", &xs(&[1, 2, 3])).unwrap();
        w.store("lists/b", &xs(&[])).unwrap();
        w.commit().unwrap();
    }

    let w = table.write().unwrap();
    {
        let a: Raw<'_> = w.fetch_mut("points/a").unwrap().unwrap();
        let root = VPath::root();

        // `(3, 5)` is no other point's, though `(3, 2)`, which `a` would hold once its `x` alone is written, is `b`'s.
        access::store(&a.writer, &root, &point(3, 5)).unwrap();
        assert_eq!(w.load::<Point>("points/a").unwrap(), Some(point(3, 5)));

        // `(7, 6)` is `c`'s: refused whole, `a` keeps both its coordinates.
        assert_refused_by("by_xy", access::store(&a.writer, &root, &point(7, 6)));
        assert_eq!(w.load::<Point>("points/a").unwrap(), Some(point(3, 5)));

        // The `Null` leaf with which `[9]` clears `[1, 2, 3]` first would give `a` the key of `b`, which is empty.
        // `AData::store` on its own makes one write per vnode, and the index judges the first alone: the clear.
        let lists: Raw<'_> = w.fetch_mut("lists/a").unwrap().unwrap();
        let list = root.child_name("xs");

        assert_refused_by("by_first", vec![9_i64].store(&lists.writer, &list));
        assert_eq!(w.load::<Lists>("lists/a").unwrap(), Some(xs(&[1, 2, 3])));

        access::store(&lists.writer, &list, &vec![9_i64]).unwrap();
        assert_eq!(w.load::<Lists>("lists/a").unwrap(), Some(xs(&[9])));

        // A value that changes the key of `a` lands as well.
        access::store(&lists.writer, &list, &vec![4_i64, 5]).unwrap();
        assert_eq!(w.load::<Lists>("lists/a").unwrap(), Some(xs(&[4, 5])));
    }

    assert_eq!(
        w.find::<Point>("by_xy", &[]).unwrap(),
        [point(3, 2), point(3, 5), point(7, 6)]
    );

    w.commit().unwrap();

    let r = table.read().unwrap();
    assert_eq!(r.load::<Point>("points/a").unwrap(), Some(point(3, 5)));
    assert_eq!(r.load::<Lists>("lists/a").unwrap(), Some(xs(&[4, 5])));
    assert_eq!(
        r.find::<Point>("by_xy", &[]).unwrap(),
        [point(3, 2), point(3, 5), point(7, 6)]
    );
    assert_eq!(r.find::<Lists>("by_first", &[]).unwrap(), [xs(&[]), xs(&[4, 5])]);
}

/// Stores an entity whose age another one holds, under directories that the store creates:
/// the refusal takes them back too.
fn store_under_new_directories(table: &Table) {
    {
        let w = table.write().unwrap();
        w.store("teams/red/lead", &user(1, 30)).unwrap();
        w.commit().unwrap();
    }

    let w = table.write().unwrap();
    assert_refused(w.store("teams/blue/lead", &user(2, 30)));
    assert_eq!(names(w.ls("teams").unwrap()), ["red"]);

    w.store("teams/blue/lead", &user(2, 31)).unwrap();
    w.commit().unwrap();

    let r = table.read().unwrap();
    assert_eq!(names(r.ls("teams").unwrap()), ["blue", "red"]);
    assert_eq!(r.find::<User>("by_age", &[]).unwrap(), [user(1, 30), user(2, 31)]);
}

/// Creates directories where `by_age`, over `users/*` with its `Null`s not distinct, selects them:
/// a directory has no age, so the index refuses one while `nobody`, a user with no age, holds the `Null` key,
/// and indexes one otherwise, which then refuses a user with no age in turn.
fn mkdir_beside_an_ageless_user(table: &Table) {
    {
        let w = table.write().unwrap();
        w.store("users/nobody", &ageless(1)).unwrap();
        w.store("users/bob", &user(2, 40)).unwrap();
        w.commit().unwrap();
    }

    let w = table.write().unwrap();

    // `users/team` would hold the key of `nobody`, whether it is the directory asked for or one above it.
    assert_refused(w.mkdir("users/team"));
    assert_refused(w.mkdir("users/team/sub"));
    assert_eq!(names(w.ls("users").unwrap()), ["bob", "nobody"]);

    // A directory already there, `users` or the root, and one the index does not select, are no refusal.
    w.mkdir("users").unwrap();
    w.mkdir("").unwrap();
    w.mkdir("staging/team").unwrap();
    assert_eq!(w.find::<User>("by_age", &[Scalar::Null]).unwrap(), [ageless(1)]);

    // Once `nobody` is gone, `users/team` takes the `Null` key: a user with no age is refused in turn.
    assert!(w.rm("users/nobody").unwrap());
    w.mkdir("users/team/sub").unwrap();
    assert_refused(w.store("users/nobody", &ageless(1)));
    assert_eq!(names(w.ls("users").unwrap()), ["bob", "team"]);

    w.commit().unwrap();

    let r = table.read().unwrap();
    assert_eq!(names(r.ls("users").unwrap()), ["bob", "team"]);
    assert_eq!(names(r.ls("users/team").unwrap()), ["sub"]);
    assert_eq!(names(r.ls("staging").unwrap()), ["team"]);
    assert_eq!(r.find::<User>("by_age", &[]).unwrap(), [user(2, 40)]);
}

#[test]
fn a_write_that_a_unique_index_refuses_changes_nothing() {
    let db = ArborDb::create_in_memory().unwrap();
    let table = db.open_table("t").unwrap();
    table.create_index(&by_age("users/*")).unwrap();

    write_duplicate_ages(&table);
}

#[test]
fn an_operation_through_an_accessor_that_a_unique_index_refuses_changes_nothing() {
    let db = ArborDb::create_in_memory().unwrap();
    let table = db.open_table("t").unwrap();
    table.create_index(&by_age("users/*")).unwrap();
    table.create_index(&by_lead_age()).unwrap();

    write_duplicate_ages_through_accessors(&table);
}

#[test]
fn a_value_stored_whole_through_an_accessor_is_judged_whole_by_a_unique_index() {
    let db = ArborDb::create_in_memory().unwrap();
    let table = db.open_table("t").unwrap();
    table.create_index(&by_xy()).unwrap();
    table.create_index(&by_first()).unwrap();

    store_whole_values_through_accessors(&table);
}

#[test]
fn a_store_that_a_unique_index_refuses_takes_back_the_directories_it_created() {
    let db = ArborDb::create_in_memory().unwrap();
    let table = db.open_table("t").unwrap();
    table.create_index(&by_age("teams/*/lead")).unwrap();

    store_under_new_directories(&table);
}

#[test]
fn a_mkdir_that_a_unique_index_refuses_creates_nothing() {
    let db = ArborDb::create_in_memory().unwrap();
    let table = db.open_table("t").unwrap();
    table
        .create_index(&by_age("users/*").with_nulls(Nulls::NotDistinct))
        .unwrap();

    mkdir_beside_an_ageless_user(&table);
}

#[test]
fn a_mutation_that_fails_on_its_own_under_a_unique_index_leaves_every_entity_indexed() {
    let db = ArborDb::create_in_memory().unwrap();
    let table = db.open_table("t").unwrap();
    table.create_index(&by_age("users/*")).unwrap();
    seed(&table);

    // Each takes the entry of `bob` out of the index, then fails, though the index refuses nothing:
    // a copy and a move of a missing value onto `bob`, a store under `bob`, which is a file,
    // and a directory made at `bob`, or under him.
    let w = table.write().unwrap();
    assert_matches!(w.cp("staging/missing", "users/bob"), Err(AdbError::ValueNotFound(_)));
    assert_matches!(w.mv("staging/missing", "users/bob"), Err(AdbError::ValueNotFound(_)));
    assert_matches!(w.store("users/bob/badge", &1_i64), Err(AdbError::CannotAccess(_)));
    assert_matches!(w.mkdir("users/bob"), Err(AdbError::CannotAccess(_)));
    assert_matches!(w.mkdir("users/bob/badges"), Err(AdbError::CannotAccess(_)));

    // `bob` is as it was, and still indexed.
    assert_eq!(w.load::<User>("users/bob").unwrap(), Some(user(2, 40)));
    assert_eq!(w.find::<User>("by_age", &[]).unwrap(), [user(1, 30), user(2, 40)]);

    w.commit().unwrap();

    let r = table.read().unwrap();
    assert_eq!(r.find::<User>("by_age", &[]).unwrap(), [user(1, 30), user(2, 40)]);
}

#[test]
fn a_value_left_with_no_age_is_refused_where_nulls_are_not_distinct() {
    let db = ArborDb::create_in_memory().unwrap();
    let table = db.open_table("t").unwrap();
    table
        .create_index(&by_age("users/*").with_nulls(Nulls::NotDistinct))
        .unwrap();

    {
        let w = table.write().unwrap();
        w.store("users/nobody", &ageless(1)).unwrap();
        w.store("users/bob", &user(2, 40)).unwrap();
        w.commit().unwrap();
    }

    // The directory `users/team` would be an entity of the index, with no age, as `nobody` has none.
    let w = table.write().unwrap();
    assert_refused(w.store("users/team/x", &user(3, 30)));
    assert_eq!(names(w.ls("users").unwrap()), ["bob", "nobody"]);

    // Through an accessor, `bob` would be left with no age either: removed, or cleared to `None`.
    {
        let bob: MapMut<'_, Option<i64>> = w.fetch_mut("users/bob").unwrap().unwrap();

        assert_refused(bob.remove("age"));
        assert_refused(bob.get("age").unwrap().unwrap().clear());
        assert_eq!(w.load::<User>("users/bob").unwrap(), Some(user(2, 40)));

        // A new age replaces his in one write: the index sees no value without an age in between.
        bob.insert("age", &Some(41)).unwrap();
        bob.get("age").unwrap().unwrap().set(Some(&42)).unwrap();
        assert_eq!(w.load::<User>("users/bob").unwrap(), Some(user(2, 42)));
    }

    w.commit().unwrap();

    let r = table.read().unwrap();
    assert_eq!(names(r.ls("users").unwrap()), ["bob", "nobody"]);
    assert_eq!(r.find::<User>("by_age", &[]).unwrap(), [ageless(1), user(2, 42)]);
}

#[cfg(feature = "entry-timestamps")]
#[test]
fn a_refused_write_leaves_the_times_of_its_value() {
    let db = ArborDb::create_in_memory().unwrap();
    let table = db.open_table("t").unwrap();
    table.create_index(&by_age("users/*")).unwrap();
    seed(&table);

    let w = table.write().unwrap();
    let times = w.times("users/bob").unwrap();
    assert!(times.is_some());

    std::thread::sleep(std::time::Duration::from_millis(2));
    assert_refused(w.store("users/bob", &user(2, 30)));
    assert_eq!(w.times("users/bob").unwrap(), times);

    // Through an accessor too, once its reads are recorded: a scalar set, and an entry inserted.
    let bob: MapMut<'_, i64> = w.fetch_mut("users/bob").unwrap().unwrap();
    let age: LeafMut<'_, i64> = bob.get("age").unwrap().unwrap();
    let times = w.times("users/bob").unwrap();

    std::thread::sleep(std::time::Duration::from_millis(2));
    assert_refused(age.set(&30));
    assert_refused(bob.insert("age", &30));
    assert_eq!(w.times("users/bob").unwrap(), times);
}

#[cfg(feature = "entry-timestamps")]
#[test]
fn a_refused_mkdir_leaves_the_times_of_the_directory_it_would_create_in() {
    let db = ArborDb::create_in_memory().unwrap();
    let table = db.open_table("t").unwrap();
    table
        .create_index(&by_age("users/*").with_nulls(Nulls::NotDistinct))
        .unwrap();

    {
        let w = table.write().unwrap();
        w.store("users/nobody", &ageless(1)).unwrap();
        w.commit().unwrap();
    }

    let w = table.write().unwrap();
    let times = w.times("users").unwrap();
    assert!(times.is_some());

    std::thread::sleep(std::time::Duration::from_millis(2));
    assert_refused(w.mkdir("users/team"));
    assert_eq!(w.times("users").unwrap(), times);

    // Once `nobody` has an age, the index admits the directory, and creating it changes them.
    w.store("users/nobody", &user(1, 30)).unwrap();
    let times = w.times("users").unwrap();

    std::thread::sleep(std::time::Duration::from_millis(2));
    w.mkdir("users/team").unwrap();
    assert_ne!(w.times("users").unwrap(), times);
}

/// The same writes on a protected database, by a user other than its master:
/// each refused write leaves its values sealed, or awaiting their seal, as they were,
/// so that her transaction commits, and a guest verifies every value it holds.
#[cfg(feature = "permissions")]
mod protected {
    use std::path::Path;

    use arbordb::{
        index::{IndexDef, Nulls},
        ArborDb,
        Table,
    };

    use super::{by_age, by_first, by_lead_age, by_xy, names, point, team, user, xs, Lists, Point, Team, User};

    /// Creates a protected database at `path`, whose master registers `indexes` on table `t`,
    /// then runs `operate` on that table as `alice`, a user authenticated by the password `alice-pw`.
    fn as_alice(path: &Path, indexes: &[IndexDef], operate: fn(&Table)) {
        let master = ArborDb::create(path).unwrap().change_password("pw").unwrap();
        master.add_user("alice", "alice-pw", false).unwrap();

        let table = master.open_table("t").unwrap();
        for index in indexes {
            table.create_index(index).unwrap();
        }

        drop(table);
        drop(master);

        let alice = ArborDb::open_with_authentication(path, "alice", "alice-pw").unwrap();
        operate(&alice.open_table("t").unwrap());
    }

    #[test]
    fn a_write_that_a_unique_index_refuses_changes_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("db.redb");
        as_alice(&path, &[by_age("users/*")], super::write_duplicate_ages);

        // A guest verifies the signature of every value, the ones the refused writes left included.
        let guest = ArborDb::open(&path).unwrap();
        let r = guest.open_table("t").unwrap().read().unwrap();
        assert_eq!(names(r.ls("users").unwrap()), ["alice", "bob", "carol"]);
        assert_eq!(r.load::<User>("users/bob").unwrap(), Some(user(2, 41)));
        assert_eq!(r.load::<User>("staging/dup").unwrap(), Some(user(3, 30)));
        assert_eq!(r.load::<User>("batch/x").unwrap(), Some(user(4, 50)));
        assert_eq!(
            r.find::<User>("by_age", &[]).unwrap(),
            [user(1, 30), user(3, 35), user(2, 41)]
        );
    }

    #[test]
    fn an_operation_through_an_accessor_that_a_unique_index_refuses_changes_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("db.redb");
        as_alice(
            &path,
            &[by_age("users/*"), by_lead_age()],
            super::write_duplicate_ages_through_accessors,
        );

        let guest = ArborDb::open(&path).unwrap();
        let r = guest.open_table("t").unwrap().read().unwrap();
        assert_eq!(r.load::<User>("users/bob").unwrap(), Some(user(2, 41)));
        assert_eq!(r.load::<Team>("teams/blue").unwrap(), Some(team(vec![user(2, 31)])));
        assert_eq!(
            r.find::<Team>("by_lead_age", &[]).unwrap(),
            [
                team(vec![user(1, 30)]),
                team(vec![user(2, 31)]),
                team(vec![user(8, 37), user(7, 36)])
            ]
        );
    }

    #[test]
    fn a_value_stored_whole_through_an_accessor_is_judged_whole_by_a_unique_index() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("db.redb");
        as_alice(
            &path,
            &[by_xy(), by_first()],
            super::store_whole_values_through_accessors,
        );

        // A guest verifies the signature of each value stored whole.
        let guest = ArborDb::open(&path).unwrap();
        let r = guest.open_table("t").unwrap().read().unwrap();
        assert_eq!(r.load::<Point>("points/a").unwrap(), Some(point(3, 5)));
        assert_eq!(r.load::<Lists>("lists/a").unwrap(), Some(xs(&[4, 5])));
    }

    #[test]
    fn a_store_that_a_unique_index_refuses_takes_back_the_directories_it_created() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("db.redb");
        as_alice(&path, &[by_age("teams/*/lead")], super::store_under_new_directories);

        let guest = ArborDb::open(&path).unwrap();
        let r = guest.open_table("t").unwrap().read().unwrap();
        assert_eq!(names(r.ls("teams").unwrap()), ["blue", "red"]);
        assert_eq!(r.load::<User>("teams/blue/lead").unwrap(), Some(user(2, 31)));
    }

    #[test]
    fn a_mkdir_that_a_unique_index_refuses_creates_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("db.redb");
        let index = by_age("users/*").with_nulls(Nulls::NotDistinct);
        as_alice(&path, &[index], super::mkdir_beside_an_ageless_user);

        let guest = ArborDb::open(&path).unwrap();
        let r = guest.open_table("t").unwrap().read().unwrap();
        assert_eq!(names(r.ls("users").unwrap()), ["bob", "team"]);
        assert_eq!(names(r.ls("users/team").unwrap()), ["sub"]);
        assert_eq!(r.load::<User>("users/bob").unwrap(), Some(user(2, 40)));
        assert_eq!(r.load::<User>("users/nobody").unwrap(), None::<User>);
    }
}
