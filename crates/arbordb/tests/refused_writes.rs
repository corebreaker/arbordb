//! A write through a mutable accessor lands, or fails: none answers `Ok` and lands nowhere.
//!
//! An accessor from [`fetch_mut`](arbordb::txn::WriteTxn::fetch_mut) works on the file that its path names
//! when each of its operations runs, whatever its transaction stores, removes or moves beside it.
//! Once no file is there — removed, or moved away —, each read and each write through it fails
//! with [`ValueNotFound`](AdbError::ValueNotFound), as `fetch_mut` answers `None` for a missing file,
//! and none recreates the file. A write that the value has no room for — through a leaf,
//! or a container of the other kind, or past the end of a list —
//! fails with [`UnexpectedNode`](AdbError::UnexpectedNode) or [`IndexOutOfRange`](AdbError::IndexOutOfRange).
//!
//! Either way, a refused write changes nothing: its transaction goes on, and commits what it wrote besides,
//! with each value of its indexes still indexed.

use arbordb::{
    data::{LeafMut, MapMut, SeqMut},
    AdbError,
    AdbResult,
    ArborDb,
    Table,
};

use std::{collections::BTreeMap, fmt::Debug};

/// A value of named integers.
type Fields = BTreeMap<String, i64>;

/// A value of named lists of integers.
type Lists = BTreeMap<String, Vec<i64>>;

/// A value of named integers, built from `(name, integer)` pairs.
fn fields<const N: usize>(pairs: [(&str, i64); N]) -> Fields {
    pairs.into_iter().map(|(name, n)| (name.to_string(), n)).collect()
}

/// A value holding the one list `xs`, of `elements`.
fn xs(elements: &[i64]) -> Lists {
    BTreeMap::from([(String::from("xs"), elements.to_vec())])
}

/// Asserts that `result` failed for want of a file at `path`.
#[track_caller]
fn assert_gone<T: Debug>(result: AdbResult<T>, path: &str) {
    match result {
        Err(AdbError::ValueNotFound(missing)) if missing.to_string() == path => {}
        other => panic!("expected no value at '{path}', got {other:?}"),
    }
}

/// Asserts that `result` failed for want of room in the value, as `refusal` puts it:
/// only an [`UnexpectedNode`](AdbError::UnexpectedNode) or an [`IndexOutOfRange`](AdbError::IndexOutOfRange) error
/// reads "unexpected vnode" or "list index out of range".
#[track_caller]
fn assert_no_room<T: Debug>(result: AdbResult<T>, refusal: &str) {
    match result {
        Err(error) => assert_eq!(error.to_string(), refusal),
        Ok(value) => panic!("expected the write to be refused with \"{refusal}\", got Ok({value:?})"),
    }
}

/// Removes files that accessors are open on, then operates through each:
/// a map's insert of a scalar or of a list, and its removal, even of nothing;
/// a leaf's set, below the root of its value or at it; a list's push.
/// Every write fails, as every read does, and none recreates its file.
fn operate_on_removed_files(table: &Table) {
    const REMOVED: [&str; 4] = ["removed", "removed_lists", "pushed", "scalar"];

    {
        let w = table.write().unwrap();
        w.store("removed", &fields([("a", 1)])).unwrap();
        w.store("removed_lists", &xs(&[1])).unwrap();
        w.store("pushed", &xs(&[1, 2, 3, 4])).unwrap();
        w.store("scalar", &1i64).unwrap();
        w.commit().unwrap();
    }

    let w = table.write().unwrap();
    {
        let map: MapMut<'_, i64> = w.fetch_mut("removed").unwrap().unwrap();
        let a: LeafMut<'_, i64> = map.get("a").unwrap().unwrap();
        let lists: MapMut<'_, Vec<i64>> = w.fetch_mut("removed_lists").unwrap().unwrap();
        let pushed: MapMut<'_, Vec<i64>> = w.fetch_mut("pushed").unwrap().unwrap();
        let list: SeqMut<'_, i64> = pushed.get("xs").unwrap().unwrap();
        let scalar: LeafMut<'_, i64> = w.fetch_mut("scalar").unwrap().unwrap();

        for path in REMOVED {
            assert!(w.rm(path).unwrap());
        }

        assert_gone(map.insert("b", &2), "removed");
        assert_gone(map.remove("a"), "removed");
        assert_gone(map.remove("absent"), "removed");
        assert_gone(a.set(&5), "removed");
        assert_gone(lists.insert("b", &vec![7, 8]), "removed_lists");
        assert_gone(list.push(&5), "pushed");
        assert_gone(scalar.set(&5), "scalar");

        // Nor does a read see a value that the file never held.
        assert_gone(map.keys(), "removed");
        assert_gone(map.get("a").map(|a| a.is_some()), "removed");
        assert_gone(a.get(), "removed");
        assert_gone(list.len(), "pushed");
        assert_gone(scalar.get(), "scalar");

        for path in REMOVED {
            assert!(!w.exists(path).unwrap(), "'{path}' was recreated");
        }
    }

    // The transaction goes on, and commits the rest of what it wrote.
    w.store("kept", &fields([("a", 1)])).unwrap();
    w.commit().unwrap();

    let r = table.read().unwrap();
    for path in REMOVED {
        assert!(!r.exists(path).unwrap(), "'{path}' was recreated");
    }

    assert_eq!(r.load::<Fields>("kept").unwrap(), Some(fields([("a", 1)])));
}

/// Moves away a file that accessors are open on, then writes through them: each write fails,
/// and leaves the moved value as it was. An accessor follows its path, not the file,
/// so it writes to the value stored at that path next.
fn operate_on_a_moved_file(table: &Table) {
    {
        let w = table.write().unwrap();
        w.store("moved", &fields([("a", 1)])).unwrap();
        w.commit().unwrap();
    }

    let w = table.write().unwrap();
    {
        let map: MapMut<'_, i64> = w.fetch_mut("moved").unwrap().unwrap();
        let a: LeafMut<'_, i64> = map.get("a").unwrap().unwrap();

        w.mv("moved", "elsewhere").unwrap();
        assert_gone(a.set(&5), "moved");
        assert_gone(map.insert("b", &2), "moved");
        assert!(!w.exists("moved").unwrap());
        assert_eq!(w.load::<Fields>("elsewhere").unwrap(), Some(fields([("a", 1)])));

        // A value stored at the path again is the one the accessors write to.
        w.store("moved", &fields([("a", 10)])).unwrap();
        a.set(&5).unwrap();
        map.insert("b", &6).unwrap();
    }

    w.commit().unwrap();

    let r = table.read().unwrap();
    assert_eq!(r.load::<Fields>("elsewhere").unwrap(), Some(fields([("a", 1)])));
    assert_eq!(r.load::<Fields>("moved").unwrap(), Some(fields([("a", 5), ("b", 6)])));
}

/// Rewrites files that accessors are open on, then writes through them:
/// a write that the new value has no room for fails, naming what is in its way, and changes nothing
/// — a field of a value replaced by a scalar, an element of a list truncated before it —,
/// while a write that it keeps room for lands.
fn operate_on_rewritten_files(table: &Table) {
    const NOT_AN_OBJECT: &str = "unexpected vnode at '': expected object, found leaf";

    {
        let w = table.write().unwrap();
        w.store("reshaped", &fields([("a", 1)])).unwrap();
        w.store("truncated", &xs(&[1, 2, 3, 4])).unwrap();
        w.store("rewritten", &fields([("a", 1)])).unwrap();
        w.commit().unwrap();
    }

    let w = table.write().unwrap();
    {
        let map: MapMut<'_, i64> = w.fetch_mut("reshaped").unwrap().unwrap();
        let lists: MapMut<'_, Vec<i64>> = w.fetch_mut("reshaped").unwrap().unwrap();
        let a: LeafMut<'_, i64> = map.get("a").unwrap().unwrap();

        // A scalar holds no field, be it a scalar or a list.
        w.store("reshaped", &9i64).unwrap();
        assert_no_room(a.set(&5), NOT_AN_OBJECT);
        assert_no_room(map.insert("b", &2), NOT_AN_OBJECT);
        assert_no_room(lists.insert("b", &vec![7, 8]), NOT_AN_OBJECT);

        // A list holds no element past its end.
        let truncated: MapMut<'_, Vec<i64>> = w.fetch_mut("truncated").unwrap().unwrap();
        let last: LeafMut<'_, i64> = truncated.get("xs").unwrap().unwrap().get(3).unwrap().unwrap();

        w.store("truncated", &xs(&[7])).unwrap();
        assert_no_room(last.set(&5), "list index out of range at 'xs[3]': 3 (length 1)");

        // An object without the field takes it.
        let rewritten: MapMut<'_, i64> = w.fetch_mut("rewritten").unwrap().unwrap();
        let a: LeafMut<'_, i64> = rewritten.get("a").unwrap().unwrap();

        w.store("rewritten", &fields([("z", 26)])).unwrap();
        a.set(&5).unwrap();

        assert_eq!(w.load::<i64>("reshaped").unwrap(), Some(9));
        assert_eq!(w.load::<Lists>("truncated").unwrap(), Some(xs(&[7])));
    }

    w.commit().unwrap();

    let r = table.read().unwrap();
    assert_eq!(r.load::<i64>("reshaped").unwrap(), Some(9));
    assert_eq!(r.load::<Lists>("truncated").unwrap(), Some(xs(&[7])));
    assert_eq!(
        r.load::<Fields>("rewritten").unwrap(),
        Some(fields([("a", 5), ("z", 26)]))
    );
}

#[test]
fn every_operation_through_an_accessor_fails_once_its_file_is_removed() {
    let db = ArborDb::create_in_memory().unwrap();

    operate_on_removed_files(&db.open_table("t").unwrap());
}

#[test]
fn a_write_through_an_accessor_follows_its_path_once_its_file_is_moved_away() {
    let db = ArborDb::create_in_memory().unwrap();

    operate_on_a_moved_file(&db.open_table("t").unwrap());
}

#[test]
fn a_write_that_a_rewritten_value_has_no_room_for_fails_and_changes_nothing() {
    let db = ArborDb::create_in_memory().unwrap();

    operate_on_rewritten_files(&db.open_table("t").unwrap());
}

/// A derived accessor writes through the same cursor as the containers do, and is refused the same writes;
/// so is a derived value stored through a container accessor, and an indexed value keeps its entries.
#[cfg(feature = "derive")]
mod derived {
    use super::{assert_gone, assert_no_room};

    use arbordb::{
        data::{LeafMut, MapMut, Scalar},
        index::{IndexColumn, IndexDef},
        path::VPath,
        AData,
        ArborDb,
    };

    use std::collections::BTreeMap;

    /// A value with a scalar field and a list field.
    #[derive(AData, Debug, PartialEq)]
    struct Account {
        balance: i64,
        history: Vec<i64>,
    }

    /// A value of one of three shapes: a unit, a struct, or a tuple variant.
    #[derive(AData, Debug, PartialEq)]
    enum Shape {
        Dot,
        Circle { radius: i64 },
        Pair(i64, i64),
    }

    fn account() -> Account {
        Account {
            balance: 100,
            history: vec![50, 50],
        }
    }

    #[test]
    fn a_derived_accessor_is_refused_a_write_that_cannot_land() {
        let db = ArborDb::create_in_memory().unwrap();
        let table = db.open_table("t").unwrap();

        {
            let w = table.write().unwrap();
            w.store("removed", &account()).unwrap();
            w.store("reshaped", &account()).unwrap();
            w.commit().unwrap();
        }

        let w = table.write().unwrap();
        {
            let removed: ArborAccountMut<'_> = w.fetch_mut("removed").unwrap().unwrap();
            let reshaped: ArborAccountMut<'_> = w.fetch_mut("reshaped").unwrap().unwrap();

            assert!(w.rm("removed").unwrap());
            assert_gone(removed.balance_mut().set(&1), "removed");
            assert_gone(removed.history_mut().push(&1), "removed");
            assert_gone(removed.balance_mut().get(), "removed");
            assert!(!w.exists("removed").unwrap());

            // A list holds no field.
            w.store("reshaped", &vec![1i64]).unwrap();
            assert_no_room(
                reshaped.balance_mut().set(&1),
                "unexpected vnode at '': expected object, found list",
            );
        }

        w.commit().unwrap();

        let r = table.read().unwrap();
        assert!(!r.exists("removed").unwrap());
        assert_eq!(r.load::<Vec<i64>>("reshaped").unwrap(), Some(vec![1]));
    }

    #[test]
    fn a_derived_value_stored_through_an_accessor_is_refused_where_it_cannot_land() {
        const NOT_AN_OBJECT: &str = "unexpected vnode at '': expected object, found leaf";

        let db = ArborDb::create_in_memory().unwrap();
        let table = db.open_table("t").unwrap();

        {
            let w = table.write().unwrap();
            let accounts = BTreeMap::from([(String::from("a"), account())]);
            let shapes = BTreeMap::from([(String::from("a"), Shape::Dot)]);

            w.store("accounts", &accounts).unwrap();
            w.store("shapes", &shapes).unwrap();
            w.commit().unwrap();
        }

        let w = table.write().unwrap();
        {
            let accounts: MapMut<'_, Account> = w.fetch_mut("accounts").unwrap().unwrap();
            let shapes: MapMut<'_, Shape> = w.fetch_mut("shapes").unwrap().unwrap();

            // A scalar holds no field: neither a struct, nor an enum of any shape.
            w.store("accounts", &1i64).unwrap();
            w.store("shapes", &1i64).unwrap();
            assert_no_room(accounts.insert("b", &account()), NOT_AN_OBJECT);

            let circle = Shape::Circle {
                radius: 1,
            };

            for shape in [Shape::Dot, circle, Shape::Pair(1, 2)] {
                assert_no_room(shapes.insert("b", &shape), NOT_AN_OBJECT);
            }
        }

        w.commit().unwrap();

        let r = table.read().unwrap();
        assert_eq!(r.load::<i64>("accounts").unwrap(), Some(1));
        assert_eq!(r.load::<i64>("shapes").unwrap(), Some(1));
    }

    /// A member, indexed by age.
    #[derive(AData, Debug, PartialEq)]
    struct Member {
        age:    i64,
        scores: Vec<i64>,
    }

    /// A member aged 30, with `scores`.
    fn member(scores: &[i64]) -> Member {
        Member {
            age:    30,
            scores: scores.to_vec(),
        }
    }

    #[test]
    fn a_refused_write_keeps_its_value_indexed() {
        let db = ArborDb::create_in_memory().unwrap();
        let table = db.open_table("t").unwrap();
        let by_age = IndexDef::new(
            String::from("by_age"),
            String::from("members/*"),
            vec![IndexColumn::asc(VPath::root().child_name("age"))],
            false,
        );

        table.create_index(&by_age).unwrap();

        {
            let w = table.write().unwrap();
            w.store("members/alice", &member(&[1, 2, 3, 4])).unwrap();
            w.commit().unwrap();
        }

        let w = table.write().unwrap();
        {
            let alice: ArborMemberMut<'_> = w.fetch_mut("members/alice").unwrap().unwrap();
            let last: LeafMut<'_, i64> = alice.scores_mut().get(3).unwrap().unwrap();

            w.store("members/alice", &member(&[1])).unwrap();

            // The write takes the value's entry out of the index before it is refused, and puts it back.
            assert_no_room(last.set(&5), "list index out of range at 'scores[3]': 3 (length 1)");
            assert_eq!(w.find::<Member>("by_age", &[Scalar::I64(30)]).unwrap(), [member(&[1])]);
        }

        w.commit().unwrap();

        let r = table.read().unwrap();
        assert_eq!(r.find::<Member>("by_age", &[Scalar::I64(30)]).unwrap(), [member(&[1])]);
    }
}

/// The same operations on a protected database, through the accessors of a user other than its master:
/// each of her writes is checked against her right on its file, as each of her reads is.
#[cfg(feature = "permissions")]
mod protected {
    use super::{fields, Fields};

    use arbordb::{
        data::{LeafMut, MapMut, Scalar},
        index::{IndexColumn, IndexDef},
        path::VPath,
        AdbError,
        AdbResult,
        ArborDb,
        Table,
    };

    use std::{fmt::Debug, path::Path};

    /// Creates a protected database at `path`, its master authenticated by the password `pw`,
    /// with two users besides it, `alice` and `bob`, each authenticated by the password `{name}-pw`.
    fn create_with_users(path: &Path) -> ArborDb {
        let master = ArborDb::create(path).unwrap().change_password("pw").unwrap();
        master.add_user("alice", "alice-pw", false).unwrap();
        master.add_user("bob", "bob-pw", false).unwrap();

        master
    }

    /// Opens the database at `path` as `user`.
    fn open_as(path: &Path, user: &str) -> ArborDb {
        ArborDb::open_with_authentication(path, user, &format!("{user}-pw")).unwrap()
    }

    /// Runs `operate` on table `t` of a fresh protected database, opened as `alice`.
    fn as_alice(operate: fn(&Table)) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("db.redb");
        drop(create_with_users(&path));

        let alice = open_as(&path, "alice");
        operate(&alice.open_table("t").unwrap());
    }

    /// Asserts that `result` failed for a right its principal lacks.
    #[track_caller]
    fn assert_denied<T: Debug>(result: AdbResult<T>) {
        match result {
            Err(AdbError::PermissionDenied(_)) => {}
            other => panic!("expected a refusal, got {other:?}"),
        }
    }

    #[test]
    fn every_operation_through_an_accessor_fails_once_its_file_is_removed() {
        as_alice(super::operate_on_removed_files);
    }

    #[test]
    fn a_write_through_an_accessor_follows_its_path_once_its_file_is_moved_away() {
        as_alice(super::operate_on_a_moved_file);
    }

    #[test]
    fn a_write_that_a_rewritten_value_has_no_room_for_fails_and_changes_nothing() {
        as_alice(super::operate_on_rewritten_files);
    }

    #[test]
    fn a_write_refused_for_a_right_its_principal_lacks_keeps_its_value_indexed() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("db.redb");
        let by_age = IndexDef::new(
            String::from("by_age"),
            String::from("users/*"),
            vec![IndexColumn::asc(VPath::root().child_name("age"))],
            false,
        );

        let master = create_with_users(&path);
        master.open_table("t").unwrap().create_index(&by_age).unwrap();
        drop(master);

        {
            let alice = open_as(&path, "alice");
            let w = alice.open_table("t").unwrap().write().unwrap();
            w.store("users/alice", &fields([("age", 30)])).unwrap();
            w.commit().unwrap();
        }

        // Bob may read Alice's value, but neither modify nor remove it:
        // each write takes the value's entry out of the index before it is refused, and puts it back.
        let bob = open_as(&path, "bob");
        let table = bob.open_table("t").unwrap();
        let w = table.write().unwrap();
        {
            let user: MapMut<'_, i64> = w.fetch_mut("users/alice").unwrap().unwrap();
            let age: LeafMut<'_, i64> = user.get("age").unwrap().unwrap();

            assert_denied(age.set(&31));
        }

        assert_denied(w.rm("users/alice"));
        assert_eq!(
            w.find::<Fields>("by_age", &[Scalar::I64(30)]).unwrap(),
            [fields([("age", 30)])]
        );
        w.commit().unwrap();

        let r = table.read().unwrap();
        assert_eq!(
            r.find::<Fields>("by_age", &[Scalar::I64(30)]).unwrap(),
            [fields([("age", 30)])]
        );
    }
}
