//! A change that an [`ArborDb`] makes to its users, its groups or its protection reaches what depends on it
//! before it returns: the integrity seals of the a-nodes it edits, the caches that hold them,
//! and the index entries of the values it removes.

#![cfg(feature = "permissions")]

use arbordb::{
    acl::{AclClass, Rights},
    data::Scalar,
    index::{IndexColumn, IndexDef},
    path::VPath,
    AdbError,
    ArborDb,
    Value,
};

use redb::{Database, ReadableDatabase, ReadableTable, ReadableTableMetadata, TableDefinition};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};

/// An account: its fields, which the indexes key.
type Account = BTreeMap<String, String>;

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
    assert!(matches!(master.remove_group("staff"), Err(AdbError::Tampered(_))));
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
