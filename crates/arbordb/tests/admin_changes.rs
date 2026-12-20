//! A change that an [`ArborDb`] makes to its users, its groups or its protection reaches what depends on it
//! before it returns: the integrity seals of the a-nodes it edits, and the caches that hold them.

#![cfg(feature = "permissions")]

use arbordb::{
    acl::{AclClass, Rights},
    data::Scalar,
    AdbError,
    ArborDb,
    Value,
};

use redb::{Database, ReadableTable, TableDefinition};
use std::path::{Path, PathBuf};

/// The data table backing the `"t"` table, as the raw engine sees it: an `AKey` (`u128`) to an entry blob.
const DATA: TableDefinition<u128, &[u8]> = TableDefinition::new("t");

fn leaf(n: i64) -> Value {
    Value::Leaf(Scalar::I64(n))
}

fn text(s: &str) -> Value {
    Value::Leaf(Scalar::Str(String::from(s)))
}

fn group(name: &str) -> AclClass {
    AclClass::Group(String::from(name))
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
