//! A change that an [`ArborDb`] makes to its users, its groups or its protection reaches what depends on it
//! before it returns: the integrity seals of the a-nodes it edits, the caches that hold them,
//! the index entries of the values it removes, and the handles already open on the database,
//! with the tables they opened.
//!
//! A handle follows its user, at its next transaction: it loses a group that its user leaves, gains one it joins,
//! and takes its new name; once its user is removed, it is refused every call.
//! A handle of an unprotected database, kept across its promotion, acts as its guest.
//! A change of password leaves the other handles of the user as they are, and a transaction begun before a change
//! keeps the principal it began with. Each change holds once the database is reopened.

#![cfg(feature = "permissions")]

use std::{
    assert_matches,
    collections::BTreeMap,
    path::{Path, PathBuf},
};

use redb::{Database, ReadableDatabase, ReadableTable, ReadableTableMetadata, TableDefinition};

use arbordb::{
    acl::{AclClass, Rights},
    data::Scalar,
    index::{IndexColumn, IndexDef},
    path::VPath,
    AdbError,
    AdbResult,
    ArborDb,
    Value,
};

/// An account: its fields, which the indexes key.
type Account = BTreeMap<String, String>;

/// The message with which a handle whose user was removed is refused, for the user `alice`.
const REMOVED: &str = "the user 'alice' was removed";

/// The message with which the administration of users and groups refuses a user that administers nothing.
const ADMINS_ONLY: &str = "administration requires the master user or a master-group member";

/// The message with which a call that would register or drop an index refuses a user that administers nothing.
const MANAGERS_ONLY: &str = "managing indexes requires the master user or a master-group member";

/// The message with which a compaction refuses a user that administers nothing.
const COMPACTORS_ONLY: &str = "compacting a database requires the master user or a master-group member";

/// The message with which a write refuses the guest.
const GUEST_READ_ONLY: &str = "the guest user is read-only";

/// The data table backing the `"t"` table, as the raw engine sees it: an `AKey` (`u128`) to an entry blob.
const DATA: TableDefinition<u128, &[u8]> = TableDefinition::new("t");

/// The shared index table, as the raw engine sees it.
const INDEX: TableDefinition<&[u8], &[u8]> = TableDefinition::new("$index");

fn leaf(n: i64) -> Value {
    Value::Leaf(Scalar::I64(n))
}

fn text(s: &str) -> Value {
    Value::Leaf(Scalar::Str(String::from(s)))
}

fn group(name: &str) -> AclClass {
    AclClass::Group(String::from(name))
}

fn account(field: &str, value: &str) -> Account {
    BTreeMap::from([(String::from(field), String::from(value))])
}

/// A unique index over the emails of the users.
fn by_email() -> IndexDef {
    let columns = vec![IndexColumn::asc(VPath::root().child_name("email"))];

    IndexDef::new(String::from("by_email"), String::from("users/*"), columns, true)
}

/// An index over the tags of the shared notes.
fn by_tag() -> IndexDef {
    let columns = vec![IndexColumn::asc(VPath::root().child_name("tag"))];

    IndexDef::new(String::from("by_tag"), String::from("shared/*"), columns, false)
}

/// A throwaway on-disk database path, for the cases that reopen the database.
fn tmp_db() -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("db.redb");

    (dir, path)
}

/// Whether `result` is a refusal with exactly `message`.
fn refused<T>(result: AdbResult<T>, message: &str) -> bool {
    matches!(result, Err(AdbError::PermissionDenied(got)) if got == message)
}

/// Whether `result` is a refusal, whatever its message.
fn denied<T>(result: AdbResult<T>) -> bool {
    matches!(result, Err(AdbError::PermissionDenied(_)))
}

/// Flips the last byte of the entry of table `t` whose blob contains `needle`,
/// as a program that bypasses ArborDb to touch the raw file would.
fn tamper_entry_containing(path: &Path, needle: &[u8]) {
    let db = Database::open(path).unwrap();
    let txn = db.begin_write().unwrap();
    {
        let mut table = txn.open_table(DATA).unwrap();

        let key = table
            .iter()
            .unwrap()
            .map(|item| item.unwrap())
            .find(|(_, value)| value.value().windows(needle.len()).any(|window| window == needle))
            .map(|(key, _)| key.value())
            .expect("no data entry contains the needle");

        let mut bytes = table.get(key).unwrap().unwrap().value().to_vec();
        let last = bytes.len() - 1;
        bytes[last] ^= 0x01;

        table.insert(key, bytes.as_slice()).unwrap();
    }
    txn.commit().unwrap();
}

/// The number of rows of the shared index table, read straight out of the file.
fn index_rows(path: &Path) -> u64 {
    let db = Database::open(path).unwrap();
    let txn = db.begin_read().unwrap();

    txn.open_table(INDEX).unwrap().len().unwrap()
}

/// A protected database at `path`, whose master manages `alice`, the group `staff`,
/// and the file `docs/plan`, which `staff` may modify and no one else may read.
fn staffed(path: &Path, alice_in_staff: bool) -> ArborDb {
    let master = ArborDb::create(path).unwrap().change_password("m").unwrap();
    master.add_user("alice", "a", false).unwrap();
    master.add_group("staff").unwrap();

    if alice_in_staff {
        master.assign_user_to_group("alice", "staff").unwrap();
    }

    let w = master.open_table("t").unwrap().write().unwrap();
    w.store_value("docs/plan", &leaf(1)).unwrap();
    w.set_acl("docs/plan", group("staff"), Rights::Modify).unwrap();
    w.set_acl("docs/plan", AclClass::Other, Rights::None).unwrap();
    w.commit().unwrap();

    master
}

#[test]
fn removing_a_group_reseals_each_a_node_whose_acl_named_it() {
    let (_dir, path) = tmp_db();

    {
        let master = ArborDb::create(&path).unwrap().change_password("pw").unwrap();
        master.add_group("staff").unwrap();
        master.add_group("crew").unwrap();

        // The group names a directory and a file in one table, and a file in another.
        for name in ["t", "u"] {
            let w = master.open_table(name).unwrap().write().unwrap();
            w.store_value("docs/plan", &leaf(1)).unwrap();
            w.store_value("docs/memo", &leaf(2)).unwrap();
            w.set_acl("docs/plan", group("staff"), Rights::Modify).unwrap();
            w.set_acl("docs/plan", group("crew"), Rights::Access).unwrap();
            w.commit().unwrap();
        }

        let table = master.open_table("t").unwrap();
        {
            let w = table.write().unwrap();
            w.set_acl("docs", group("staff"), Rights::Access).unwrap();
            w.commit().unwrap();
        }

        // A read before the removal fills the caches with the a-nodes that it edits.
        assert_eq!(table.read().unwrap().load_value("docs/plan").unwrap(), Some(leaf(1)));
        assert_eq!(table.read().unwrap().groups("docs").unwrap(), vec!["staff"]);

        master.remove_group("staff").unwrap();

        // Each a-node whose ACL named the group verifies at once, for a read as for a write,
        // and its ACL keeps every other group.
        for name in ["t", "u"] {
            let r = master.open_table(name).unwrap().read().unwrap();
            assert_eq!(r.load_value("docs/plan").unwrap(), Some(leaf(1)));
            assert_eq!(r.load_value("docs/memo").unwrap(), Some(leaf(2)));
            assert_eq!(r.groups("docs/plan").unwrap(), vec!["crew"]);
            assert_eq!(r.get_acl("docs/plan", group("crew")).unwrap(), Rights::Access);
        }

        assert!(table.read().unwrap().groups("docs").unwrap().is_empty());

        let w = table.write().unwrap();
        w.cp("docs", "copy").unwrap();
        w.commit().unwrap();
    }

    // Reopened, the master verifies each MAC, and the guest each signature.
    {
        let master = ArborDb::open_with_authentication(&path, "master", "pw").unwrap();
        let r = master.open_table("u").unwrap().read().unwrap();
        assert_eq!(r.load_value("docs/plan").unwrap(), Some(leaf(1)));
    }

    let guest = ArborDb::open(&path).unwrap();
    for name in ["t", "u"] {
        let r = guest.open_table(name).unwrap().read().unwrap();
        assert_eq!(r.load_value("docs/plan").unwrap(), Some(leaf(1)));
        assert_eq!(r.ls("docs").unwrap().len(), 2);
    }
}

#[test]
fn removing_a_group_refuses_an_a_node_altered_outside_the_library_and_changes_nothing() {
    let (_dir, path) = tmp_db();

    {
        let master = ArborDb::create(&path).unwrap().change_password("pw").unwrap();
        master.add_group("staff").unwrap();

        let w = master.open_table("t").unwrap().write().unwrap();
        w.store_value("docs/plan", &text("payload_plan")).unwrap();
        w.set_acl("docs/plan", group("staff"), Rights::Access).unwrap();
        w.commit().unwrap();
    }

    tamper_entry_containing(&path, b"payload_plan");

    // Resealing the a-node would launder the alteration into a valid seal: the removal is refused whole.
    let master = ArborDb::open_with_authentication(&path, "master", "pw").unwrap();
    assert_matches!(master.remove_group("staff"), Err(AdbError::Tampered(_)));
    assert_eq!(master.list_groups().unwrap(), vec!["master", "staff", "super"]);
}

#[test]
fn a_read_after_the_promotion_finds_the_seals_it_wrote() {
    let db = ArborDb::create_in_memory().unwrap();
    let table = db.open_table("t").unwrap();

    {
        let w = table.write().unwrap();
        w.store_value("docs/plan", &leaf(1)).unwrap();
        w.commit().unwrap();
    }

    // A read before the promotion fills the caches with each a-node and its inode, which has no seal yet.
    {
        let r = table.read().unwrap();
        assert_eq!(r.owner("docs/plan").unwrap(), None);
        assert_eq!(r.load_value("docs/plan").unwrap(), Some(leaf(1)));
    }

    let master = db.change_password("m").unwrap();
    let r = master.open_table("t").unwrap().read().unwrap();
    assert_eq!(r.load_value("docs/plan").unwrap(), Some(leaf(1)));
    assert_eq!(r.owner("docs/plan").unwrap(), Some(String::from("master")));
}

#[test]
fn removing_a_user_takes_the_values_it_reaps_out_of_the_indexes() {
    let (_dir, path) = tmp_db();

    {
        let master = ArborDb::create(&path).unwrap().change_password("pw").unwrap();
        master.add_user("alice", "a", false).unwrap();

        let table = master.open_table("t").unwrap();
        table.create_index(&by_email()).unwrap();
        table.create_index(&by_tag()).unwrap();

        // The directory of the users is the master's, and any user may add itself to it.
        {
            let w = table.write().unwrap();
            w.store("users/bob", &account("email", "bob@example.io")).unwrap();
            w.set_acl("users", AclClass::Other, Rights::Modify).unwrap();
            w.commit().unwrap();
        }

        let alice = master.clone().with_authentication("alice", "a").unwrap();
        {
            let w = alice.open_table("t").unwrap().write().unwrap();
            w.store("users/alice", &account("email", "alice@example.io")).unwrap();
            w.store("shared/x", &account("tag", "red")).unwrap();
            w.commit().unwrap();
        }

        // A value of the master's, in a directory of alice's, which the removal reaps with it.
        {
            let w = table.write().unwrap();
            w.store("shared/y", &account("tag", "red")).unwrap();
            w.commit().unwrap();
        }

        master.remove_user("alice").unwrap();

        // No entry is left of a value the removal reaped: alice's email is free again.
        let w = table.write().unwrap();
        w.store("users/carol", &account("email", "alice@example.io")).unwrap();

        let tagged: Vec<Account> = w.find("by_tag", &[Scalar::Str(String::from("red"))]).unwrap();
        assert!(tagged.is_empty());
        w.commit().unwrap();
    }

    // Reopened, the index holds the entries of bob and carol alone.
    assert_eq!(index_rows(&path), 2);

    let master = ArborDb::open_with_authentication(&path, "master", "pw").unwrap();
    let r = master.open_table("t").unwrap().read().unwrap();
    let found: Vec<Account> = r
        .find("by_email", &[Scalar::Str(String::from("alice@example.io"))])
        .unwrap();
    assert_eq!(found, vec![account("email", "alice@example.io")]);
    assert_eq!(r.owner("users/carol").unwrap(), Some(String::from("master")));
}

#[test]
fn a_handle_loses_each_group_its_user_leaves() {
    let (_dir, path) = tmp_db();

    {
        let master = staffed(&path, true);
        master.assign_user_to_group("alice", "master").unwrap();

        let alice = master.clone().with_authentication("alice", "a").unwrap();
        let clone = alice.clone();
        let table = alice.open_table("t").unwrap();

        // While in both groups, alice modifies the file, administers users, manages indexes and compacts the database.
        {
            let w = table.write().unwrap();
            w.store_value("docs/plan", &leaf(2)).unwrap();
            w.commit().unwrap();
        }

        alice.add_user("eve", "e", false).unwrap();
        table.create_index(&by_email()).unwrap();
        assert!(table.check_index("by_email").unwrap().is_sound());
        assert!(alice.compact().is_ok());

        master.remove_user_from_group("alice", "master").unwrap();
        master.remove_user_from_group("alice", "staff").unwrap();

        // The handle, a clone of it and the table it opened before lose both groups at once.
        let w = table.write().unwrap();
        assert!(denied(w.store_value("docs/plan", &leaf(3))));
        drop(w);

        assert!(denied(table.read().unwrap().load_value("docs/plan")));
        assert!(denied(
            clone.open_table("t").unwrap().read().unwrap().load_value("docs/plan")
        ));

        assert!(refused(alice.add_user("mallory", "x", false), ADMINS_ONLY));
        assert!(refused(clone.remove_user("eve"), ADMINS_ONLY));
        assert!(refused(table.delete_index("by_email"), MANAGERS_ONLY));
        assert!(refused(table.check_index("by_email"), MANAGERS_ONLY));
        assert!(refused(table.repair_index("by_email"), MANAGERS_ONLY));
        assert!(refused(alice.compact(), COMPACTORS_ONLY));
        assert!(denied(alice.list_users()));

        assert_eq!(master.list_users().unwrap(), vec!["alice", "eve", "guest", "master"]);
        assert_eq!(
            master
                .open_table("t")
                .unwrap()
                .read()
                .unwrap()
                .load_value("docs/plan")
                .unwrap(),
            Some(leaf(2))
        );
    }

    // Reopened, alice is in neither group.
    let alice = ArborDb::open_with_authentication(&path, "alice", "a").unwrap();
    assert!(denied(
        alice.open_table("t").unwrap().read().unwrap().load_value("docs/plan")
    ));
    assert!(refused(alice.add_group("crew"), ADMINS_ONLY));
}

#[test]
fn a_handle_gains_each_group_its_user_joins_at_its_next_transaction() {
    let (_dir, path) = tmp_db();

    {
        let master = staffed(&path, false);
        let alice = master.clone().with_authentication("alice", "a").unwrap();
        let table = alice.open_table("t").unwrap();

        assert!(denied(table.read().unwrap().load_value("docs/plan")));

        master.assign_user_to_group("alice", "staff").unwrap();

        let w = table.write().unwrap();
        assert_eq!(w.load_value("docs/plan").unwrap(), Some(leaf(1)));
        w.store_value("docs/plan", &leaf(2)).unwrap();
        w.commit().unwrap();

        assert_eq!(table.read().unwrap().load_value("docs/plan").unwrap(), Some(leaf(2)));
    }

    // Reopened, alice is in the group still.
    let alice = ArborDb::open_with_authentication(&path, "alice", "a").unwrap();
    assert_eq!(
        alice
            .open_table("t")
            .unwrap()
            .read()
            .unwrap()
            .load_value("docs/plan")
            .unwrap(),
        Some(leaf(2))
    );
}

#[test]
fn a_transaction_begun_before_a_change_keeps_its_principal() {
    let (_dir, path) = tmp_db();
    let master = staffed(&path, true);
    let alice = master.clone().with_authentication("alice", "a").unwrap();
    let table = alice.open_table("t").unwrap();

    let before = table.read().unwrap();
    master.remove_user_from_group("alice", "staff").unwrap();

    // The snapshot reads as the user it began as; the next one as the user is now.
    assert_eq!(before.load_value("docs/plan").unwrap(), Some(leaf(1)));
    assert!(denied(table.read().unwrap().load_value("docs/plan")));
}

#[test]
fn a_handle_of_a_removed_user_is_refused_every_call() {
    let (_dir, path) = tmp_db();

    {
        let master = staffed(&path, true);
        master.assign_user_to_group("alice", "master").unwrap();

        let alice = master.clone().with_authentication("alice", "a").unwrap();
        let table = alice.open_table("t").unwrap();
        {
            let w = table.write().unwrap();
            w.store_value("notes/own", &leaf(1)).unwrap();
            w.commit().unwrap();
        }

        master.remove_user("alice").unwrap();

        // Every transaction, administration and index management is refused, the table opened before included.
        assert!(refused(table.read(), REMOVED));
        assert!(refused(table.write(), REMOVED));
        assert!(refused(alice.open_table("t").unwrap().write(), REMOVED));
        assert!(refused(table.create_index(&by_email()), REMOVED));
        assert!(refused(table.delete_index("by_email"), REMOVED));
        assert!(refused(table.check_indexes(), REMOVED));
        assert!(refused(table.repair_index("by_email"), REMOVED));
        assert!(refused(alice.add_user("mallory", "x", false), REMOVED));
        assert!(refused(alice.list_groups(), REMOVED));
        assert!(refused(alice.compact(), REMOVED));
        assert!(refused(alice.flush_access_times(), REMOVED));
        assert!(refused(alice.clone().change_password("x"), REMOVED));

        // It reports the name it had and writes nothing: it is read-only.
        assert!(alice.is_readonly());
        assert_eq!(alice.current_user(), Some("alice"));

        // It may still authenticate as another user.
        let again = alice.clone().with_authentication("master", "m").unwrap();
        assert_eq!(again.current_user(), Some("master"));
        assert!(
            again
                .open_table("t")
                .unwrap()
                .read()
                .unwrap()
                .load_value("notes/own")
                .unwrap()
                .is_none()
        );
    }

    // Reopened, the user is gone.
    assert_matches!(
        ArborDb::open_with_authentication(&path, "alice", "a").map(drop),
        Err(AdbError::AuthenticationFailed)
    );
}

#[test]
fn a_handle_kept_across_the_promotion_acts_as_the_guest() {
    let (_dir, path) = tmp_db();

    {
        let db = ArborDb::create(&path).unwrap();
        let old = db.clone();
        let table = old.open_table("t").unwrap();

        {
            let w = table.write().unwrap();
            w.store_value("early", &leaf(1)).unwrap();
            w.commit().unwrap();
        }

        let master = db.change_password("m").unwrap();
        {
            let w = master.open_table("t").unwrap().write().unwrap();
            w.store_value("secret", &leaf(42)).unwrap();
            w.set_acl("secret", AclClass::Other, Rights::None).unwrap();
            w.commit().unwrap();
        }

        // It reads as the guest, verifying each signature, through the table it opened before as through a new one,
        // and writes nothing.
        assert_eq!(old.current_user(), Some("guest"));
        assert!(old.is_readonly());

        // A change made since, which concerns no guest, leaves it the guest.
        master.add_group("crew").unwrap();

        for table in [table, old.open_table("t").unwrap()] {
            let r = table.read().unwrap();
            assert_eq!(r.load_value("early").unwrap(), Some(leaf(1)));
            assert!(denied(r.load_value("secret")));

            assert!(refused(table.write(), GUEST_READ_ONLY));
            assert!(refused(table.create_index(&by_email()), GUEST_READ_ONLY));
            assert!(refused(table.check_indexes(), MANAGERS_ONLY));
            assert!(refused(table.repair_index("by_email"), GUEST_READ_ONLY));
        }

        assert!(refused(old.compact(), GUEST_READ_ONLY));
        assert!(refused(old.flush_access_times(), GUEST_READ_ONLY));
        assert!(refused(old.add_group("staff"), ADMINS_ONLY));
        assert!(denied(old.clone().change_password("x")));

        // It may pin a key or authenticate, as a guest may.
        let pinned = old.clone().with_pubkey(master.pubkey().unwrap()).unwrap();
        assert_eq!(
            pinned
                .open_table("t")
                .unwrap()
                .read()
                .unwrap()
                .load_value("early")
                .unwrap(),
            Some(leaf(1))
        );

        let again = old.with_authentication("master", "m").unwrap();
        let r = again.open_table("t").unwrap().read().unwrap();
        assert_eq!(r.load_value("secret").unwrap(), Some(leaf(42)));
    }

    // Reopened, each value is the master's, and the guest reads the one that others may read.
    {
        let master = ArborDb::open_with_authentication(&path, "master", "m").unwrap();
        let r = master.open_table("t").unwrap().read().unwrap();
        assert_eq!(r.owner("early").unwrap(), Some(String::from("master")));
        assert_eq!(r.load_value("secret").unwrap(), Some(leaf(42)));
    }

    let guest = ArborDb::open(&path).unwrap();
    let r = guest.open_table("t").unwrap().read().unwrap();
    assert_eq!(r.load_value("early").unwrap(), Some(leaf(1)));
    assert!(denied(r.load_value("secret")));
}

#[test]
fn a_rename_reaches_the_name_of_each_open_handle() {
    let (_dir, path) = tmp_db();

    {
        let master = staffed(&path, true);
        let alice = master.clone().with_authentication("alice", "a").unwrap();
        let clone = alice.clone();

        master.rename_user("alice", "alicia").unwrap();
        master.rename_group("staff", "team").unwrap();

        assert_eq!(alice.current_user(), Some("alicia"));
        assert_eq!(clone.current_user(), Some("alicia"));

        // It keeps its rights, which follow its uid and the gids of its groups.
        let w = alice.open_table("t").unwrap().write().unwrap();
        w.store_value("docs/plan", &leaf(2)).unwrap();
        w.store_value("notes/own", &leaf(3)).unwrap();
        w.commit().unwrap();

        let r = master.open_table("t").unwrap().read().unwrap();
        assert_eq!(r.owner("notes/own").unwrap(), Some(String::from("alicia")));
        assert_eq!(r.groups("docs/plan").unwrap(), vec!["team"]);
    }

    // Reopened, the user authenticates under its new name alone.
    assert_matches!(
        ArborDb::open_with_authentication(&path, "alice", "a").map(drop),
        Err(AdbError::AuthenticationFailed)
    );

    let alicia = ArborDb::open_with_authentication(&path, "alicia", "a").unwrap();
    assert_eq!(
        alicia
            .open_table("t")
            .unwrap()
            .read()
            .unwrap()
            .load_value("docs/plan")
            .unwrap(),
        Some(leaf(2))
    );
}

#[test]
fn a_password_change_leaves_the_other_handles_of_the_user_working() {
    let (_dir, path) = tmp_db();

    {
        let master = ArborDb::create(&path).unwrap().change_password("m").unwrap();
        master.add_user("alice", "a", false).unwrap();

        let first = master.clone().with_authentication("alice", "a").unwrap();
        let second = master.clone().with_authentication("alice", "a").unwrap();
        let second = second.change_password("b").unwrap();

        // As a process keeps running once its user changed its password, each handle goes on as it was.
        for alice in [&first, &second] {
            let w = alice.open_table("t").unwrap().write().unwrap();
            w.store_value("notes/plan", &leaf(1)).unwrap();
            w.commit().unwrap();

            assert_eq!(alice.current_user(), Some("alice"));
        }
    }

    // Reopened, the user authenticates with its new password alone.
    assert_matches!(
        ArborDb::open_with_authentication(&path, "alice", "a").map(drop),
        Err(AdbError::AuthenticationFailed)
    );

    let alice = ArborDb::open_with_authentication(&path, "alice", "b").unwrap();
    let r = alice.open_table("t").unwrap().read().unwrap();
    assert_eq!(r.load_value("notes/plan").unwrap(), Some(leaf(1)));
}
