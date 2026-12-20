//! Coverage for the `permissions` surface: promotion back-fill of pre-existing data, the user/group lifecycle,
//! the guards that reject built-in and frozen principals, a non-administrator, or a name taken or unknown,
//! the ACL changes the root and an unprotected database refuse, the reaping of a removed user's values,
//! protected reads below a file or in a table never written, and the sources a public key refuses.

#![cfg(feature = "permissions")]

use arbordb::{
    acl::{AclClass, Rights},
    data::{AValue, Scalar},
    entry::EntryKind,
    perm::PublicKey,
    AdbError,
    ArborDb,
    Value,
};

use std::{collections::BTreeMap, path::PathBuf};

fn leaf(n: i64) -> Value {
    Value::Leaf(Scalar::I64(n))
}

fn tmp_db() -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("db.redb");

    (dir, path)
}

#[test]
fn promotion_backfills_acls_and_integrity_on_preexisting_data() {
    let db = ArborDb::create_in_memory().unwrap();

    // Write data while the database is still unprotected.
    {
        let table = db.open_table("t").unwrap();
        let w = table.write().unwrap();
        w.store_value("a/b", &leaf(1)).unwrap();
        w.store_value("c", &leaf(2)).unwrap();
        w.commit().unwrap();
    }

    // Promotion stamps a master-owned ACL and seals integrity on every pre-existing
    // a-node, so the data stays readable and is now owned.
    let master = db.change_password("pw").unwrap();
    let table = master.open_table("t").unwrap();
    let r = table.read().unwrap();

    assert_eq!(r.load_value("a/b").unwrap(), Some(leaf(1)));
    assert_eq!(r.load_value("c").unwrap(), Some(leaf(2)));
    assert_eq!(r.owner("a/b").unwrap(), Some(String::from("master")));
}

#[test]
fn user_and_group_lifecycle_round_trips() {
    let master = ArborDb::create_in_memory().unwrap().change_password("pw").unwrap();

    // `create_group` also makes a same-named group and adds the user to it.
    master.add_user("bob", "pw1", true).unwrap();
    master.add_user("alice", "pw2", false).unwrap();
    master.add_group("staff").unwrap();

    master.assign_user_to_group("alice", "staff").unwrap();
    master.assign_user_to_group("alice", "staff").unwrap(); // idempotent
    master.remove_user_from_group("alice", "staff").unwrap();
    master.remove_user_from_group("alice", "staff").unwrap(); // idempotent

    master.rename_user("alice", "alicia").unwrap();
    master.rename_group("staff", "team").unwrap();

    assert!(master.list_users().unwrap().contains(&String::from("alicia")));
    assert!(master.list_groups().unwrap().contains(&String::from("team")));

    master.remove_user("alicia").unwrap();
    assert!(!master.list_users().unwrap().contains(&String::from("alicia")));
}

#[test]
fn admin_guards_reject_built_ins_frozen_users_and_clashes() {
    let master = ArborDb::create_in_memory().unwrap().change_password("pw").unwrap();
    master.add_group("staff").unwrap();

    // The built-in master user and the built-in groups cannot be renamed.
    assert!(matches!(
        master.rename_user("master", "boss"),
        Err(AdbError::PermissionDenied(_))
    ));
    assert!(matches!(
        master.rename_group("super", "elite"),
        Err(AdbError::PermissionDenied(_))
    ));

    // Renaming a group onto an existing name clashes.
    master.add_group("other").unwrap();
    assert!(master.rename_group("staff", "other").is_err());

    // The frozen guest user cannot be assigned to any group.
    assert!(matches!(
        master.assign_user_to_group("guest", "other"),
        Err(AdbError::Frozen(_))
    ));

    // Unknown users / groups are reported, not silently ignored.
    assert!(master.assign_user_to_group("nobody", "other").is_err());
    assert!(master.assign_user_to_group("guest", "nogroup").is_err());
    assert!(master.rename_user("nobody", "x").is_err());
    assert!(master.rename_group("nogroup", "x").is_err());
}

#[test]
fn a_guest_cannot_perform_administration() {
    let (_dir, path) = tmp_db();
    ArborDb::create(&path).unwrap().change_password("pw").unwrap();

    // Reopening without credentials lands on the read-only guest principal.
    let guest = ArborDb::open(&path).unwrap();
    assert_eq!(guest.current_user(), Some("guest"));

    // Every administration entry point is refused — both the `admin_key` and the
    // `admin_creds` guards.
    assert!(matches!(guest.add_group("g"), Err(AdbError::PermissionDenied(_))));
    assert!(matches!(
        guest.add_user("u", "p", false),
        Err(AdbError::PermissionDenied(_))
    ));
    assert!(matches!(
        guest.rename_user("master", "x"),
        Err(AdbError::PermissionDenied(_))
    ));
    assert!(matches!(
        guest.assign_user_to_group("master", "super"),
        Err(AdbError::PermissionDenied(_))
    ));
}

#[test]
fn acl_queries_handle_absent_paths_the_root_and_unknown_groups() {
    let master = ArborDb::create_in_memory().unwrap().change_password("pw").unwrap();
    let table = master.open_table("t").unwrap();

    {
        let w = table.write().unwrap();
        w.store_value("file", &leaf(1)).unwrap();
        w.commit().unwrap();
    }

    let r = table.read().unwrap();

    // An absent path: `get_acl` errors, `owner`/`groups` report nothing.
    assert!(r.get_acl("missing", AclClass::User).is_err());
    assert_eq!(r.owner("missing").unwrap(), None);
    assert!(r.groups("missing").unwrap().is_empty());

    // The root carries no stored ACL: no rights, no owner, no groups.
    assert_eq!(r.get_acl("", AclClass::User).unwrap(), Rights::None);
    assert_eq!(r.owner("").unwrap(), None);
    assert!(r.groups("").unwrap().is_empty());

    // A group class naming a group that does not exist grants nothing.
    assert_eq!(
        r.get_acl("file", AclClass::Group(String::from("nogroup"))).unwrap(),
        Rights::None
    );
}

#[test]
fn acl_name_resolution_through_a_write_transaction() {
    let master = ArborDb::create_in_memory().unwrap().change_password("pw").unwrap();
    master.add_group("staff").unwrap();
    let table = master.open_table("t").unwrap();

    let w = table.write().unwrap();
    w.store_value("file", &leaf(1)).unwrap();
    w.add_group("file", "staff").unwrap();

    // Reading ACL metadata through the writer resolves the owner and group *names*
    // via the write transaction's own name-resolution path.
    assert_eq!(w.owner("file").unwrap(), Some(String::from("master")));
    assert_eq!(w.groups("file").unwrap(), vec![String::from("staff")]);
    assert_eq!(
        w.get_acl("file", AclClass::Group(String::from("staff"))).unwrap(),
        Rights::Access
    );

    w.commit().unwrap();
}

#[test]
fn chown_is_allowed_for_the_owner_and_refused_for_a_non_owner() {
    let (_dir, path) = tmp_db();

    {
        let db = ArborDb::create(&path).unwrap().change_password("m").unwrap();
        db.add_user("alice", "a", false).unwrap();
        db.add_user("bob", "b", false).unwrap();
    }

    // Alice creates and thus owns a file, and — as its owner — may hand it to Bob.
    {
        let alice = ArborDb::open_with_authentication(&path, "alice", "a").unwrap();
        let t = alice.open_table("data").unwrap();
        let w = t.write().unwrap();
        w.store_value("f", &leaf(1)).unwrap();
        w.chown("f", "bob").unwrap();
        w.commit().unwrap();
    }

    // Alice no longer owns it (and is no administrator), so she may not chown it back.
    {
        let alice = ArborDb::open_with_authentication(&path, "alice", "a").unwrap();
        let t = alice.open_table("data").unwrap();
        let w = t.write().unwrap();
        assert!(matches!(w.chown("f", "alice"), Err(AdbError::PermissionDenied(_))));
    }
}

#[test]
fn promoting_a_database_another_handle_protected_is_refused() {
    let db = ArborDb::create_in_memory().unwrap();
    let stale = db.clone();
    db.change_password("pw").unwrap();

    // The clone acts as the guest of the database it shares, which is protected now: it has no password to change.
    assert!(matches!(
        stale.change_password("other"),
        Err(AdbError::PermissionDenied(message)) if message == "the guest user has no password to change"
    ));
}

#[test]
fn an_unprotected_database_has_no_user_group_or_acl_to_change() {
    let db = ArborDb::create_in_memory().unwrap();
    let table = db.open_table("t").unwrap();
    let w = table.write().unwrap();
    w.store_value("file", &leaf(1)).unwrap();

    // No user to hand a value to, no group to add it to, and no ACL on it to change.
    assert!(matches!(w.chown("file", "bob"), Err(AdbError::CannotAccess(_))));
    assert!(matches!(w.add_group("file", "staff"), Err(AdbError::CannotAccess(_))));
    assert!(matches!(
        w.set_acl("file", AclClass::Other, Rights::Access),
        Err(AdbError::CannotAccess(_))
    ));
}

#[test]
fn administration_refuses_a_name_taken_or_unknown() {
    let master = ArborDb::create_in_memory().unwrap().change_password("pw").unwrap();
    master.add_user("bob", "b", false).unwrap();
    master.add_user("carol", "c", false).unwrap();
    master.add_group("staff").unwrap();

    // A name already taken: by a user, or by the group a new user would get.
    assert!(matches!(
        master.add_user("bob", "x", false),
        Err(AdbError::CannotAccess(_))
    ));
    assert!(matches!(
        master.add_user("staff", "x", true),
        Err(AdbError::CannotAccess(_))
    ));
    assert!(matches!(master.add_group("staff"), Err(AdbError::CannotAccess(_))));
    assert!(matches!(
        master.rename_user("carol", "bob"),
        Err(AdbError::CannotAccess(_))
    ));

    // A name nobody holds.
    assert!(matches!(
        master.remove_user_from_group("bob", "nogroup"),
        Err(AdbError::CannotAccess(_))
    ));
    assert!(matches!(
        master.remove_user_from_group("nobody", "staff"),
        Err(AdbError::CannotAccess(_))
    ));
    assert!(matches!(master.user_groups("nobody"), Err(AdbError::CannotAccess(_))));
    assert!(matches!(
        master.group_members("nogroup"),
        Err(AdbError::CannotAccess(_))
    ));
    assert!(matches!(master.remove_group("nogroup"), Err(AdbError::CannotAccess(_))));
    assert!(matches!(master.remove_user("nobody"), Err(AdbError::CannotAccess(_))));
}

#[test]
fn acl_changes_refuse_the_root_and_an_absent_path() {
    let master = ArborDb::create_in_memory().unwrap().change_password("pw").unwrap();
    let table = master.open_table("t").unwrap();
    let w = table.write().unwrap();
    w.store_value("file", &leaf(1)).unwrap();

    // The root's ACL is fixed.
    assert!(matches!(w.chown("", "master"), Err(AdbError::PermissionDenied(_))));
    assert!(matches!(
        w.set_acl("", AclClass::Other, Rights::Access),
        Err(AdbError::PermissionDenied(_))
    ));

    // An absent path has no ACL to change.
    assert!(matches!(w.chown("missing", "master"), Err(AdbError::ValueNotFound(_))));
    assert!(matches!(
        w.set_acl("missing", AclClass::Other, Rights::Access),
        Err(AdbError::ValueNotFound(_))
    ));
}

#[test]
fn removing_a_user_reaps_its_values_inside_a_directory_it_does_not_own() {
    let master = ArborDb::create_in_memory().unwrap().change_password("pw").unwrap();
    master.add_user("bob", "b", false).unwrap();
    let table = master.open_table("t").unwrap();

    {
        let w = table.write().unwrap();
        w.mkdir("shared").unwrap();
        w.set_acl("shared", AclClass::Other, Rights::Modify).unwrap();
        w.store_value("kept", &leaf(1)).unwrap();
        w.commit().unwrap();
    }

    // Bob stores a value of his own inside the master's directory.
    {
        let bob = master.clone().with_authentication("bob", "b").unwrap();
        let w = bob.open_table("t").unwrap().write().unwrap();
        w.store_value("shared/bobs", &leaf(2)).unwrap();
        w.commit().unwrap();
    }

    master.remove_user("bob").unwrap();

    // His value goes with him; the directory and the master's own value stay.
    let r = table.read().unwrap();
    assert!(!r.exists("shared/bobs").unwrap());
    assert!(r.exists("shared").unwrap());
    assert_eq!(r.load_value("kept").unwrap(), Some(leaf(1)));
}

#[test]
fn protected_reads_find_nothing_through_a_file_or_in_a_table_never_written() {
    let master = ArborDb::create_in_memory().unwrap().change_password("pw").unwrap();

    // A table never written: its root resolves, with no entry in it.
    let fresh = master.open_table("fresh").unwrap();
    {
        let r = fresh.read().unwrap();
        assert_eq!(r.kind("").unwrap(), None);
        assert_eq!(r.load_value("a/b").unwrap(), None);

        let w = fresh.write().unwrap();
        assert_eq!(w.load_value("a/b").unwrap(), None);
    }

    let table = master.open_table("t").unwrap();
    {
        let w = table.write().unwrap();
        w.store_value("file", &leaf(1)).unwrap();
        w.commit().unwrap();
    }

    // The kind of a file is read off its verified entry; below a file, nothing resolves.
    let r = table.read().unwrap();
    assert_eq!(r.kind("file").unwrap(), Some(EntryKind::File));
    assert_eq!(r.load_value("file/x").unwrap(), None);

    // So for a writer reading back the committed tree: a missing name, or a path below a file.
    let w = table.write().unwrap();
    assert_eq!(w.load_value("missing").unwrap(), None);
    assert_eq!(w.load_value("file/x").unwrap(), None);
}

#[test]
fn a_public_key_refuses_a_missing_or_malformed_source() {
    let (dir, path) = tmp_db();
    let key_path = dir.path().join("key.pub");

    // No file, a file of the wrong length, or a directory in the file's place.
    assert!(matches!(PublicKey::read_key(&key_path), Err(AdbError::CannotAccess(_))));
    std::fs::write(&key_path, [0u8; 3]).unwrap();
    assert!(matches!(PublicKey::read_key(&key_path), Err(AdbError::Corrupt(_))));
    assert!(matches!(
        PublicKey::from_bytes([0; 32]).write_key(dir.path()),
        Err(AdbError::CannotAccess(_))
    ));

    // A bytes scalar of the wrong length, or no leaf where the key should be.
    assert!(matches!(
        PublicKey::from_scalar(&Scalar::Bytes(vec![0; 3])),
        Err(AdbError::Corrupt(_))
    ));

    let db = ArborDb::create(&path).unwrap();
    let table = db.open_table("t").unwrap();
    {
        let w = table.write().unwrap();
        w.store_value("key", &Value::Node(BTreeMap::new())).unwrap();
        w.commit().unwrap();
    }

    assert!(matches!(
        table.read().unwrap().load::<PublicKey>("key"),
        Err(AdbError::PathNotFound(_))
    ));
}
