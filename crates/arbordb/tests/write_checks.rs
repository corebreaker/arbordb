//! A protected write transaction remembers the checks it passes for its whole life — the integrity of each a-node it
//! verified, and the grade its principal was granted on each — so editing, overwriting or reading many values under
//! one directory verifies that directory once, not once per operation. What it remembers never outlives what it
//! covers: a blob altered at rest is caught by the first read of a fresh transaction, and an ACL changed earlier in a
//! transaction is enforced on every later operation of it, including a read or a write through a mutable accessor
//! opened before the change.
//!
//! A mutable accessor checks what a `load` checks: each read through it needs `Access` on its value,
//! as each write through it needs `Modify`, whatever accessor it is,
//! and a value stored through it with `access::store` needs `Modify` before any of it is stored.

#![cfg(feature = "permissions")]

use std::{
    assert_matches,
    collections::{BTreeMap, BTreeSet},
    ops::Range,
    path::{Path, PathBuf},
    sync::Arc,
};

use redb::{Database, ReadableTable, TableDefinition};

use arbordb::{
    access::{self, Reader, Writer},
    acl::{AclClass, Rights},
    data::{AData, AIdentifiable, AMut, DocumentMut, IntervalMut, LeafMut, Map, MapMut, SeqMut, SetMut, TaggedMut},
    path::VPath,
    AdbError,
    AdbResult,
    ArborDb,
    Value,
};

/// The data table backing the `"t"` table — an `AKey` (`u128`) to an entry blob.
const DATA: TableDefinition<u128, &'static [u8]> = TableDefinition::new("t");

/// How many values each test stores under one directory.
const COUNT: i64 = 64;

/// The text stored in the file the tamper of a value alters, distinctive enough to find its blob.
const TEXT: &str = "payload_gamma";

fn tmp_db() -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("db.redb");

    (dir, path)
}

/// The path of the `i`-th value: all of them sit in one directory, whose blob alone holds their names.
fn value_path(i: i64) -> String {
    format!("dir_alpha/value_{i}")
}

/// The path of the file holding [`TEXT`], in the same directory.
const TEXT_PATH: &str = "dir_alpha/text";

/// Creates a protected database at `path`, its master authenticated by the password `pw`,
/// with the values `0..COUNT` and the text file stored in table `t`.
fn seed(path: &Path) {
    let db = ArborDb::create(path).unwrap().change_password("pw").unwrap();
    let w = db.open_table("t").unwrap().write().unwrap();
    for i in 0..COUNT {
        w.store(value_path(i), &i).unwrap();
    }

    w.store(TEXT_PATH, &String::from(TEXT)).unwrap();
    w.commit().unwrap();
}

/// Opens the database at `path` as its master.
fn open_master(path: &Path) -> ArborDb {
    ArborDb::open_with_authentication(path, "master", "pw").unwrap()
}

/// Creates a protected database at `path` with two users besides its master, `alice` and `bob`,
/// each authenticated by the password `{name}-pw`.
fn create_with_users(path: &Path) {
    let master = ArborDb::create(path).unwrap().change_password("pw").unwrap();
    master.add_user("alice", "alice-pw", false).unwrap();
    master.add_user("bob", "bob-pw", false).unwrap();
}

/// Opens the database at `path` as `user`.
fn open_as(path: &Path, user: &str) -> ArborDb {
    ArborDb::open_with_authentication(path, user, &format!("{user}-pw")).unwrap()
}

/// Asserts that `result` refuses its principal the right it needed.
#[track_caller]
fn assert_denied<T>(result: AdbResult<T>) {
    let error = result.err();

    assert_matches!(error, Some(AdbError::PermissionDenied(_)));
}

/// Flips the last byte of the first data-table entry whose blob contains `needle` —
/// exactly the reach an attacker holding only redb (and not the integrity key) has.
fn tamper_entry_containing(path: &Path, needle: &[u8]) {
    let db = Database::open(path).unwrap();
    let txn = db.begin_write().unwrap();
    {
        let mut table = txn.open_table(DATA).unwrap();

        let mut found = None;
        for item in table.iter().unwrap() {
            let (key, value) = item.unwrap();
            if value.value().windows(needle.len()).any(|window| window == needle) {
                found = Some(key.value());
                break;
            }
        }

        let key = found.expect("no data entry contained the needle");
        if let Some(mut data) = table.get_mut(key).unwrap() {
            let mut bytes = data.value().to_vec();
            let last = bytes.len() - 1;
            bytes[last] ^= 0x01;
            data.insert(bytes.as_slice()).unwrap();
        }
    }
    txn.commit().unwrap();
}

/// Reads, edits and overwrites every value in one transaction of `db`, which so checks the directory they sit in
/// on every operation, and leaves the `i`-th holding `i + 2`.
fn work_through(db: &ArborDb) {
    let w = db.open_table("t").unwrap().write().unwrap();
    for i in 0..COUNT {
        assert_eq!(w.load::<i64>(value_path(i)).unwrap(), Some(i));

        let value: LeafMut<'_, i64> = w.fetch_mut(value_path(i)).unwrap().unwrap();
        value.set(&(i + 1)).unwrap();
    }

    for i in 0..COUNT {
        w.store(value_path(i), &(i + 2)).unwrap();
    }

    w.commit().unwrap();
}

#[test]
fn a_directory_altered_at_rest_is_caught_by_the_first_operation_of_a_fresh_transaction() {
    let (_dir, path) = tmp_db();
    seed(&path);

    // A transaction walks through the directory on every operation, and checks it once.
    work_through(&open_master(&path));

    // The directory blob alone holds the names of the values.
    tamper_entry_containing(&path, b"value_0");

    // A fresh transaction remembers nothing of the last one, so each of its operations walking through the directory
    // verifies it again, and refuses it: none trusts what the first one failed to verify.
    let db = open_master(&path);
    let w = db.open_table("t").unwrap().write().unwrap();

    assert_matches!(w.load::<i64>(value_path(1)), Err(AdbError::Tampered(_)));
    assert_matches!(w.get_as::<i64>(value_path(2), ""), Err(AdbError::Tampered(_)));
    assert_matches!(
        w.fetch_mut::<LeafMut<'_, i64>>(value_path(3)).map(drop),
        Err(AdbError::Tampered(_))
    );
    assert_matches!(w.store(value_path(4), &0i64), Err(AdbError::Tampered(_)));
    assert_matches!(w.store("dir_alpha/fresh", &0i64), Err(AdbError::Tampered(_)));
    drop(w);

    // So does a read transaction.
    let r = db.open_table("t").unwrap().read().unwrap();
    assert_matches!(r.load::<i64>(value_path(5)), Err(AdbError::Tampered(_)));
}

#[test]
fn a_value_altered_at_rest_is_caught_by_the_first_operation_of_a_fresh_transaction_that_reads_it() {
    let (_dir, path) = tmp_db();
    seed(&path);

    {
        let db = open_master(&path);
        work_through(&db);

        let w = db.open_table("t").unwrap().write().unwrap();
        assert_eq!(w.load::<String>(TEXT_PATH).unwrap(), Some(String::from(TEXT)));
    }

    tamper_entry_containing(&path, TEXT.as_bytes());

    let db = open_master(&path);
    let w = db.open_table("t").unwrap().write().unwrap();

    // The directory is intact, so a mutable accessor opens on the value, whose kind alone it reads;
    // each read or write through it verifies the value first, and refuses it.
    let text: LeafMut<'_, String> = w.fetch_mut(TEXT_PATH).unwrap().unwrap();
    assert_matches!(text.get(), Err(AdbError::Tampered(_)));
    assert_matches!(text.set(&String::from("payload_delta")), Err(AdbError::Tampered(_)));
    drop(text);

    // An overwrite reads the value it replaces, and a read verifies it, however many times.
    assert_matches!(w.store(TEXT_PATH, &String::from("other")), Err(AdbError::Tampered(_)));
    assert_matches!(w.load::<String>(TEXT_PATH), Err(AdbError::Tampered(_)));
    assert_matches!(w.load::<String>(TEXT_PATH), Err(AdbError::Tampered(_)));

    // The values beside it, under the same directory, are still read and written.
    assert_eq!(w.load::<i64>(value_path(0)).unwrap(), Some(2));
    w.store(value_path(0), &-1i64).unwrap();
}

#[test]
fn an_acl_change_earlier_in_a_transaction_is_enforced_on_every_later_operation_of_it() {
    let (_dir, path) = tmp_db();

    ArborDb::create(&path)
        .unwrap()
        .change_password("pw")
        .unwrap()
        .add_user("alice", "alice-pw", false)
        .unwrap();

    let alice = ArborDb::open_with_authentication(&path, "alice", "alice-pw").unwrap();
    let table = alice.open_table("t").unwrap();
    {
        let w = table.write().unwrap();
        for i in 0..COUNT {
            w.store(value_path(i), &i).unwrap();
        }

        w.commit().unwrap();
    }

    let w = table.write().unwrap();

    // Alice owns the directory: every operation under it is granted, and the grants are remembered.
    for i in 0..COUNT {
        assert_eq!(w.load::<i64>(value_path(i)).unwrap(), Some(i));
    }

    let opened: LeafMut<'_, i64> = w.fetch_mut(value_path(0)).unwrap().unwrap();
    opened.set(&-1).unwrap();
    assert_eq!(opened.get().unwrap(), -1);
    w.store(value_path(1), &-1i64).unwrap();

    // Then she takes every right on it from herself.
    w.set_acl("dir_alpha", AclClass::User, Rights::None).unwrap();

    // No operation of the transaction may walk through the directory any longer, a read, an edit or an overwrite,
    // nor may the accessor opened before the change read or write through the key it resolved then.
    assert_matches!(opened.get(), Err(AdbError::PermissionDenied(_)));
    assert_matches!(w.load::<i64>(value_path(2)), Err(AdbError::PermissionDenied(_)));
    assert_matches!(w.get_as::<i64>(value_path(3), ""), Err(AdbError::PermissionDenied(_)));
    assert_matches!(
        w.fetch_mut::<LeafMut<'_, i64>>(value_path(4)).map(drop),
        Err(AdbError::PermissionDenied(_))
    );
    assert_matches!(w.store(value_path(5), &0i64), Err(AdbError::PermissionDenied(_)));
    assert_matches!(opened.set(&-2), Err(AdbError::PermissionDenied(_)));

    // Nor may she give the rights back: changing an ACL needs `Modify` on its a-node.
    assert_matches!(
        w.set_acl("dir_alpha", AclClass::User, Rights::Delete),
        Err(AdbError::PermissionDenied(_))
    );
}

#[test]
fn a_mutable_accessor_cannot_open_on_a_value_under_a_directory_its_principal_may_not_traverse() {
    let (_dir, path) = tmp_db();
    create_with_users(&path);

    {
        let alice = open_as(&path, "alice");
        let w = alice.open_table("t").unwrap().write().unwrap();
        w.store("private/value", &7i64).unwrap();
        w.set_acl("private", AclClass::Other, Rights::None).unwrap();
        w.commit().unwrap();
    }

    // Bob may not traverse Alice's directory: opening a mutable accessor walks through it as every read does,
    // and is refused there, so no read nor write through one can reach the value behind it.
    let bob = open_as(&path, "bob");
    let w = bob.open_table("t").unwrap().write().unwrap();
    assert_matches!(
        w.fetch_mut::<LeafMut<'_, i64>>("private/value").map(drop),
        Err(AdbError::PermissionDenied(_))
    );
    assert_matches!(w.load::<i64>("private/value"), Err(AdbError::PermissionDenied(_)));
}

#[test]
fn a_read_through_a_mutable_accessor_is_refused_on_a_value_whose_own_acl_denies_access() {
    let (_dir, path) = tmp_db();
    create_with_users(&path);

    // Alice stores her values in a directory everyone may traverse, as anyone may a fresh one,
    // and hides all of them but the last from everyone else.
    {
        let alice = open_as(&path, "alice");
        let w = alice.open_table("t").unwrap().write().unwrap();
        w.store("shared/leaf", &7i64).unwrap();
        w.store("shared/seq", &vec![1i64, 2, 3]).unwrap();
        w.store("shared/map", &BTreeMap::from([(String::from("key"), 1i64)]))
            .unwrap();
        w.store("shared/set", &BTreeSet::from([1i64, 2])).unwrap();
        w.store("shared/range", &(1i64..2)).unwrap();
        w.store("shared/result", &Ok::<i64, String>(1)).unwrap();
        w.store("shared/open", &9i64).unwrap();

        for hidden in [
            "shared/leaf",
            "shared/seq",
            "shared/map",
            "shared/set",
            "shared/range",
            "shared/result",
        ] {
            w.set_acl(hidden, AclClass::Other, Rights::None).unwrap();
        }

        w.commit().unwrap();
    }

    let bob = open_as(&path, "bob");
    let w = bob.open_table("t").unwrap().write().unwrap();
    assert_denied(w.load::<i64>("shared/leaf"));

    // Bob may traverse the directory, so a mutable accessor opens on each hidden value, reading its kind alone;
    // but every read through it is refused, as a `load` of the value is, whatever accessor it is.
    let leaf: LeafMut<'_, i64> = w.fetch_mut("shared/leaf").unwrap().unwrap();
    assert_denied(leaf.get());

    let seq: SeqMut<'_, i64> = w.fetch_mut("shared/seq").unwrap().unwrap();
    assert_denied(seq.len());
    assert_denied(seq.get(0));

    let map: MapMut<'_, i64> = w.fetch_mut("shared/map").unwrap().unwrap();
    assert_denied(map.keys());
    assert_denied(map.get("key"));

    // Nor does a set tell him what it holds by a change that would change nothing.
    let set: SetMut<'_, i64> = w.fetch_mut("shared/set").unwrap().unwrap();
    assert_denied(set.contains(&1));
    assert_denied(set.insert(&1));
    assert_denied(set.remove(&3));

    // Nor does a range, whose bounds are read together.
    let range: IntervalMut<'_, Range<i64>> = w.fetch_mut("shared/range").unwrap().unwrap();
    assert_denied(range.get());
    assert_denied(range.start().get());
    assert_denied(range.set(&(1..2)));

    // Nor does a result, which of the two it is included.
    let result: TaggedMut<'_, Result<i64, String>> = w.fetch_mut("shared/result").unwrap().unwrap();
    assert_denied(result.get());
    assert_denied(result.set(&Ok(1)));

    // Nor does a document tell him so much as the kind of the value.
    let document: DocumentMut<'_> = w.fetch_mut("shared/map").unwrap().unwrap();
    assert_denied(document.get());
    assert_denied(document.kind());
    assert_denied(document.set(&Value::default()));

    // A value he may read, he reads through an accessor too, though he may not write it.
    let open: LeafMut<'_, i64> = w.fetch_mut("shared/open").unwrap().unwrap();
    assert_eq!(open.get().unwrap(), 9);
    assert_denied(open.set(&0));
}

/// A mutable accessor of the test's own, which keeps the writer `fetch_mut` opens it on.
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

/// A value that a refusal keeps from being stored: its `store` is never reached.
struct Unreached;

impl AData for Unreached {
    type Mut<'t> = MapMut<'t, i64>;
    type Ref<'t> = Map<'t, i64>;

    fn store<W: Writer>(&self, _: &W, _: &VPath) -> AdbResult<()> {
        unreachable!("a value its principal may not change is refused before it is stored")
    }

    fn load<R: Reader>(_: &R, _: &VPath) -> AdbResult<Self> {
        unreachable!("only stored")
    }
}

#[test]
fn a_value_stored_with_access_store_is_refused_before_it_is_stored_without_the_right_to_change_its_file() {
    let (_dir, path) = tmp_db();
    create_with_users(&path);

    // Alice's map, which Bob may read though not change, and her hidden one, which he may not even read.
    {
        let alice = open_as(&path, "alice");
        let w = alice.open_table("t").unwrap().write().unwrap();
        for name in ["shared/map", "shared/hidden"] {
            w.store(name, &BTreeMap::from([(String::from("key"), 1i64)])).unwrap();
        }

        w.set_acl("shared/hidden", AclClass::Other, Rights::None).unwrap();
        w.commit().unwrap();
    }

    // `access::store` takes a copy of the file's entry for a write: Bob is refused the right to change either file
    // before the value is stored, whatever right short of it he holds.
    let bob = open_as(&path, "bob");
    let w = bob.open_table("t").unwrap().write().unwrap();
    for name in ["shared/map", "shared/hidden"] {
        let raw: Raw<'_> = w.fetch_mut(name).unwrap().unwrap();
        let refused = access::store(&raw.writer, &VPath::root(), &Unreached);

        assert_matches!(
            &refused,
            Err(AdbError::PermissionDenied(message)) if message == "the Modify right is not granted here",
            "expected `Modify` refused on '{name}'"
        );
    }
}

#[test]
fn a_structural_write_through_a_mutable_accessor_that_changes_nothing_needs_no_right_to_change_its_value() {
    let (_dir, path) = tmp_db();
    create_with_users(&path);

    {
        let alice = open_as(&path, "alice");
        let w = alice.open_table("t").unwrap().write().unwrap();
        w.store("shared/map", &BTreeMap::from([(String::from("key"), vec![1i64])]))
            .unwrap();
        w.store("shared/set", &BTreeSet::from([1i64, 3])).unwrap();
        w.store("shared/range", &(1i64..3)).unwrap();
        w.store("shared/result", &Ok::<i64, String>(1)).unwrap();
        w.commit().unwrap();
    }

    // Bob may read Alice's map, though not change it.
    // Removing an entry it does not hold, or putting an equal value in place of one it holds, changes nothing,
    // and writes nothing: it needs no more than reading the map, as removing a missing value does.
    // Removing an entry it holds, or replacing it with another value, is refused.
    let bob = open_as(&path, "bob");
    let w = bob.open_table("t").unwrap().write().unwrap();
    let map: MapMut<'_, Vec<i64>> = w.fetch_mut("shared/map").unwrap().unwrap();
    assert!(!map.remove("absent").unwrap());
    assert!(!w.rm("shared/absent").unwrap());
    map.insert("key", &vec![1]).unwrap();

    assert_denied(map.remove("key"));
    assert_denied(map.insert("key", &vec![2]));
    assert_eq!(map.keys().unwrap(), ["key"]);

    // So it goes for the elements of a set, which looks for one before it changes anything.
    let set: SetMut<'_, i64> = w.fetch_mut("shared/set").unwrap().unwrap();
    assert!(!set.remove(&2).unwrap());
    assert!(!set.insert(&1).unwrap());

    assert_denied(set.remove(&1));
    assert_denied(set.insert(&2));
    assert_eq!(
        [1, 2, 3].map(|value| set.contains(&value).unwrap()),
        [true, false, true]
    );

    // And for a result or a range, set to what it holds.
    let result: TaggedMut<'_, Result<i64, String>> = w.fetch_mut("shared/result").unwrap().unwrap();
    result.set(&Ok(1)).unwrap();
    assert_denied(result.set(&Err(String::from("no"))));
    assert_eq!(result.get().unwrap().ok().unwrap().get().unwrap(), 1);

    let range: IntervalMut<'_, Range<i64>> = w.fetch_mut("shared/range").unwrap().unwrap();
    range.set(&(1..3)).unwrap();
    assert_denied(range.set(&(1..4)));
    assert_eq!(range.get().unwrap(), 1..3);
}

#[test]
fn an_acl_change_on_a_value_is_enforced_on_the_reads_through_an_accessor_opened_before_it() {
    let (_dir, path) = tmp_db();
    create_with_users(&path);

    let alice = open_as(&path, "alice");
    let table = alice.open_table("t").unwrap();
    {
        let w = table.write().unwrap();
        w.store(value_path(0), &0i64).unwrap();
        w.commit().unwrap();
    }

    let w = table.write().unwrap();
    let value: LeafMut<'_, i64> = w.fetch_mut(value_path(0)).unwrap().unwrap();
    assert_eq!(value.get().unwrap(), 0);

    // Alice takes every right on the value from herself: she still traverses its directory,
    // but may no longer read the value, through the accessor she opened before the change or otherwise.
    w.set_acl(value_path(0), AclClass::User, Rights::None).unwrap();

    assert_denied(value.get());
    assert_denied(w.load::<i64>(value_path(0)));
}

#[test]
fn a_write_through_a_mutable_accessor_follows_its_path_once_it_is_relinked() {
    let (_dir, path) = tmp_db();
    seed(&path);

    let db = open_master(&path);
    let table = db.open_table("t").unwrap();
    {
        let w = table.write().unwrap();
        let value: LeafMut<'_, i64> = w.fetch_mut(value_path(0)).unwrap().unwrap();
        value.set(&100).unwrap();

        // The accessor's key moves with the value; its path now names nothing, so a write through it re-resolves
        // the path, and fails, rather than patch the value moved away or create another in its place.
        w.mv(value_path(0), "moved").unwrap();
        assert_matches!(value.set(&200), Err(AdbError::ValueNotFound(_)));
        assert!(!w.exists(value_path(0)).unwrap());

        // A value stored at the path again is the one the accessor writes to next.
        w.store(value_path(0), &300i64).unwrap();
        value.set(&400).unwrap();

        drop(value);
        w.commit().unwrap();
    }

    let r = table.read().unwrap();
    assert_eq!(r.load::<i64>("moved").unwrap(), Some(100));
    assert_eq!(r.load::<i64>(value_path(0)).unwrap(), Some(400));
}

/// A derived accessor reads through the same cursor as the containers do, and is refused the same reads.
#[cfg(feature = "derive")]
mod derived {
    use arbordb::{
        acl::{AclClass, Rights},
        AData,
    };

    use super::{assert_denied, create_with_users, open_as, tmp_db};

    /// A value with a scalar field and a list field.
    #[derive(AData, Debug, PartialEq)]
    struct Account {
        balance: i64,
        history: Vec<i64>,
    }

    #[test]
    fn a_read_through_a_derived_mutable_accessor_is_refused_on_a_value_whose_own_acl_denies_access() {
        let (_dir, path) = tmp_db();
        create_with_users(&path);

        {
            let alice = open_as(&path, "alice");
            let w = alice.open_table("t").unwrap().write().unwrap();
            let account = Account {
                balance: 100,
                history: vec![50, 50],
            };

            w.store("shared/account", &account).unwrap();
            w.set_acl("shared/account", AclClass::Other, Rights::None).unwrap();
            w.commit().unwrap();
        }

        let bob = open_as(&path, "bob");
        let w = bob.open_table("t").unwrap().write().unwrap();
        assert_denied(w.load::<Account>("shared/account"));

        let account: ArborAccountMut<'_> = w.fetch_mut("shared/account").unwrap().unwrap();
        assert_denied(account.balance_mut().get());
        assert_denied(account.history_mut().len());
    }
}
