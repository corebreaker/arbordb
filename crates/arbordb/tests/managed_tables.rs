//! Under `permissions`, who renames a table or deletes it, and what keeps the names of the tables from an alteration.
//!
//! A table holds the values of every owner: only the master user and the members of the master group
//! rename or delete one, whatever the rights on what it holds, as they alone manage its indexes.
//! Any user who may write still creates one, which a database that records the names of its tables then adds there.
//!
//! The integrity tags of an a-node bind the name that its table has in the file, which never changes:
//! were the names of two tables exchanged in the file, each value would pass for one of the other table.
//! So the names are sealed too: a user checks them as it authenticates, and the guest as it opens a table.

#![cfg(feature = "permissions")]

mod raw_tables;

use std::{
    assert_matches,
    path::{Path, PathBuf},
};

use redb::{Database, ReadableTable, TableDefinition};

use arbordb::{
    acl::{AclClass, Rights},
    index::{IndexColumn, IndexDef},
    path::VPath,
    AdbError,
    AdbResult,
    ArborDb,
    Table,
};

use raw_tables::{contents, metadata, names_record, set_metadata, NAMES, NAMES_SIGNATURE};

/// The message with which a rename or a deletion refuses a user that administers nothing.
const MANAGERS_ONLY: &str = "renaming or deleting a table requires the master user or a master-group member";

/// The message with which a write refuses the guest.
const GUEST_READ_ONLY: &str = "the guest user is read-only";

/// A throwaway path for a database file.
fn tmp_db() -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("db.redb");

    (dir, path)
}

/// A protected database at `path`, of the users `alice`, `bob` and `root`, the latter in the master group:
/// a handle of its guest, and one of its master.
fn protected(path: &Path) -> (ArborDb, ArborDb) {
    let guest = ArborDb::create(path).unwrap();
    let master = guest.clone().change_password("m").unwrap();
    for name in ["alice", "bob", "root"] {
        master.add_user(name, name, false).unwrap();
    }
    master.assign_user_to_group("root", "master").unwrap();

    (guest, master)
}

/// Opens the database at `path` as the user `name`, whose password is its name, but that of the master,
/// or as its guest, which has none.
fn open_as(path: &Path, name: &str) -> AdbResult<ArborDb> {
    match name {
        "guest" => ArborDb::open(path),
        "master" => ArborDb::open_with_authentication(path, name, "m"),
        _ => ArborDb::open_with_authentication(path, name, name),
    }
}

/// Stores `value` at `path` in `table`.
fn store(table: &Table, path: &str, value: i64) {
    let w = table.write().unwrap();
    w.store(path, &value).unwrap();
    w.commit().unwrap();
}

/// What the user of `table` loads at `path`.
fn load(table: &Table, path: &str) -> AdbResult<Option<i64>> {
    table.read()?.load(path)
}

/// Whether `result` is a refusal with exactly `message`.
fn refused<T>(result: AdbResult<T>, message: &str) -> bool {
    matches!(result, Err(AdbError::PermissionDenied(got)) if got == message)
}

/// Checks that the owner of `db` is refused each rename and each deletion, with `message`,
/// whatever the name that it gives: that of a table, that of none, or one that no table may have.
#[track_caller]
fn assert_manages_no_table(db: &ArborDb, message: &str) {
    for name in ["users", "nothing", "", "$metadata"] {
        assert!(refused(db.rename_table(name, "people"), message), "{name}");
        assert!(refused(db.delete_table(name), message), "{name}");
    }
}

#[test]
fn only_the_master_and_the_members_of_the_master_group_rename_or_delete_a_table() {
    let (_dir, path) = tmp_db();
    let (guest, master) = protected(&path);
    let [alice, root] = ["alice", "root"].map(|name| guest.clone().with_authentication(name, name).unwrap());

    // The table is alice's own, and closed to all others.
    let table = alice.open_table("users").unwrap();
    store(&table, "ann", 41);
    let w = table.write().unwrap();
    w.set_acl("ann", AclClass::Other, Rights::None).unwrap();

    // A refusal waits for no writer: this one would never end.
    assert_manages_no_table(&alice, MANAGERS_ONLY);
    assert_manages_no_table(&guest, GUEST_READ_ONLY);
    w.commit().unwrap();
    assert_eq!(master.list_tables().unwrap(), ["users"]);

    // A member of the master group renames it, and deletes it, though it may not read what it holds.
    root.rename_table("users", "people").unwrap();
    assert_matches!(
        load(&root.open_table("people").unwrap(), "ann"),
        Err(AdbError::PermissionDenied(_))
    );
    assert_eq!(load(&table, "ann").unwrap(), Some(41));
    assert!(root.delete_table("people").unwrap());
    assert_matches!(load(&table, "ann"), Err(AdbError::TableNotFound { .. }));

    // So does the master, and no user that has left the group.
    store(&alice.open_table("users").unwrap(), "ann", 41);
    master.rename_table("users", "people").unwrap();
    master.rename_table("people", "users").unwrap();
    master.remove_user_from_group("root", "master").unwrap();
    assert_manages_no_table(&root, MANAGERS_ONLY);

    // Nor one that is removed.
    master.remove_user("root").unwrap();
    assert_manages_no_table(&root, "the user 'root' was removed");

    assert!(master.delete_table("users").unwrap());
    assert!(!master.delete_table("users").unwrap());
}

#[test]
fn a_renamed_table_keeps_its_rights_and_its_seals() {
    let (_dir, path) = tmp_db();

    {
        let (guest, master) = protected(&path);
        let alice = guest.with_authentication("alice", "alice").unwrap();
        let table = alice.open_table("users").unwrap();
        store(&table, "open", 1);
        store(&table, "closed", 2);
        let w = table.write().unwrap();
        w.set_acl("closed", AclClass::Other, Rights::None).unwrap();
        w.commit().unwrap();

        master.rename_table("users", "people").unwrap();

        // Another table takes the name, with a value at each path of the first one.
        let users = master.open_table("users").unwrap();
        store(&users, "open", 10);
        store(&users, "closed", 20);
    }

    let check = |db: ArborDb, closed: Option<i64>| {
        let name = db.current_user().map(String::from);
        assert_eq!(db.list_tables().unwrap(), ["people", "users"]);

        let [people, users] = ["people", "users"].map(|name| db.open_table(name).unwrap());
        assert_eq!(load(&people, "open").unwrap(), Some(1));
        assert_eq!(load(&users, "open").unwrap(), Some(10));
        assert_eq!(load(&users, "closed").unwrap(), Some(20));

        match closed {
            Some(_) => assert_eq!(load(&people, "closed").unwrap(), closed),
            None => assert_matches!(load(&people, "closed"), Err(AdbError::PermissionDenied(_)), "{name:?}"),
        }

        let r = people.read().unwrap();
        assert_eq!(r.owner("open").unwrap().as_deref(), Some("alice"));
        let r = users.read().unwrap();
        assert_eq!(r.owner("open").unwrap().as_deref(), Some("master"));
    };

    // Each user checks the tags of what it reads, and the guest their signatures.
    check(open_as(&path, "master").unwrap(), Some(2));
    check(open_as(&path, "alice").unwrap(), Some(2));
    check(open_as(&path, "bob").unwrap(), None);
    check(ArborDb::open(&path).unwrap(), None);
}

#[test]
fn a_table_that_any_user_creates_has_its_name_sealed_with_the_others() {
    let (_dir, path) = tmp_db();

    {
        let (_, master) = protected(&path);
        store(&master.open_table("users").unwrap(), "ann", 41);
        master.rename_table("users", "people").unwrap();
    }

    // The guest verifies the names once, and follows what the other handles of its database make of them since.
    {
        let guest = ArborDb::open(&path).unwrap();
        assert_eq!(guest.list_tables().unwrap(), ["people"]);

        let alice = guest.clone().with_authentication("alice", "alice").unwrap();
        store(&alice.open_table("notes").unwrap(), "first", 1);
        assert_eq!(guest.list_tables().unwrap(), ["notes", "people"]);
        assert_eq!(load(&guest.open_table("notes").unwrap(), "first").unwrap(), Some(1));

        // Alice manages no index: a table that only an index of hers would create is never there.
        let columns = vec![IndexColumn::asc(VPath::root())];
        let def = IndexDef::new(String::from("by_number"), String::from("*"), columns, false);
        let refused = alice.open_table("numbers").unwrap().create_index(&def);
        assert_matches!(refused, Err(AdbError::PermissionDenied(_)));
        assert_eq!(alice.list_tables().unwrap(), ["notes", "people"]);

        // The index of an administrator creates one.
        let root = guest.clone().with_authentication("root", "root").unwrap();
        root.open_table("numbers").unwrap().create_index(&def).unwrap();
    }

    // Every other change of what the seal covers keeps the names there.
    {
        let master = open_as(&path, "master").unwrap();
        master.add_user("carol", "carol", false).unwrap();
        master.add_group("staff").unwrap();
        master.assign_user_to_group("carol", "staff").unwrap();
        master.remove_group("staff").unwrap();
        let bob = master.clone().with_authentication("bob", "bob").unwrap();
        bob.change_password("bob").unwrap();
        master.remove_user("carol").unwrap();
    }

    for name in ["master", "root", "alice", "bob"] {
        let db = open_as(&path, name).unwrap();
        assert_eq!(db.list_tables().unwrap(), ["notes", "numbers", "people"], "{name}");
    }

    let guest = ArborDb::open(&path).unwrap();
    assert_eq!(guest.list_tables().unwrap(), ["notes", "numbers", "people"]);
    assert_eq!(load(&guest.open_table("notes").unwrap(), "first").unwrap(), Some(1));
    assert!(guest.open_table("numbers").unwrap().has_index("by_number").unwrap());
}

#[test]
fn names_altered_outside_the_library_are_refused() {
    let (_dir, path) = tmp_db();

    {
        let (_, master) = protected(&path);
        store(&master.open_table("a").unwrap(), "x", 1);
        store(&master.open_table("b").unwrap(), "x", 2);
        master.rename_table("a", "first").unwrap();
    }
    let [older, older_signature] = [NAMES, NAMES_SIGNATURE].map(|key| metadata(&path, key).unwrap());

    open_as(&path, "master").unwrap().rename_table("b", "second").unwrap();
    let [names, signature] = [NAMES, NAMES_SIGNATURE].map(|key| metadata(&path, key).unwrap());
    assert_eq!(names, names_record(0, &[("a", "first"), ("b", "second")]));

    let exchanged = names_record(0, &[("a", "second"), ("b", "first")]);
    let numbered = names_record(7, &[("a", "first"), ("b", "second")]);
    let mut flipped = signature.clone();
    flipped[0] ^= 1;

    /// Each alteration: the names, their signature, and whether a user, then the guest, tells it.
    type Alteration<'a> = (&'a str, Option<&'a [u8]>, Option<&'a [u8]>, bool, bool);

    let alterations: [Alteration<'_>; 8] = [
        ("two names exchanged", Some(&exchanged), Some(&signature), true, true),
        ("another number", Some(&numbered), Some(&signature), true, true),
        ("no names", None, Some(&signature), true, true),
        // A user checks the names with the rest of the metadata: the signature serves the guest alone.
        ("no signature", Some(&names), None, false, true),
        ("another signature", Some(&names), Some(&flipped), false, true),
        (
            "a signature too short",
            Some(&names),
            Some(&signature[1..]),
            false,
            true,
        ),
        // The guest holds no secret that would tell it what the last names are.
        ("older names", Some(&older), Some(&older_signature), true, false),
        ("nothing", None, None, true, false),
    ];

    for (alteration, names, signature, user_tells, guest_tells) in alterations {
        set_metadata(&path, NAMES, names);
        set_metadata(&path, NAMES_SIGNATURE, signature);

        for name in ["master", "alice"] {
            let opened = open_as(&path, name).map(drop);
            assert_eq!(
                matches!(opened, Err(AdbError::Tampered(_))),
                user_tells,
                "{alteration}, {name}"
            );
        }

        let guest = ArborDb::open(&path).unwrap();
        for tells in [
            guest.open_table("first").map(drop),
            guest.list_tables().map(drop),
            guest.open_table("nothing").map(drop),
        ] {
            assert_eq!(
                matches!(tells, Err(AdbError::Tampered(_))),
                guest_tells,
                "{alteration}, the guest"
            );
        }
    }

    // Given back, they pass.
    set_metadata(&path, NAMES, Some(&names));
    set_metadata(&path, NAMES_SIGNATURE, Some(&signature));
    open_as(&path, "alice").unwrap();

    let guest = ArborDb::open(&path).unwrap();
    assert_eq!(load(&guest.open_table("second").unwrap(), "x").unwrap(), Some(2));
}

#[test]
fn a_guest_verifies_the_names_with_the_key_that_it_pins() {
    let (_dir, path) = tmp_db();
    let [key, other] = [&path, &path.with_extension("other")].map(|path| {
        let (_, master) = protected(path);
        store(&master.open_table("users").unwrap(), "ann", 41);

        master.pubkey().unwrap()
    });

    // Before the first rename, the database records no name, and has none to sign.
    ArborDb::open(&path)
        .unwrap()
        .with_pubkey(other)
        .unwrap()
        .open_table("users")
        .unwrap();

    open_as(&path, "master")
        .unwrap()
        .rename_table("users", "people")
        .unwrap();

    let guest = ArborDb::open(&path).unwrap();
    assert_eq!(load(&guest.open_table("people").unwrap(), "ann").unwrap(), Some(41));

    // Each key is a guest's own: that the first one passes tells nothing of another.
    let pinned = guest.clone().with_pubkey(key).unwrap();
    assert_eq!(load(&pinned.open_table("people").unwrap(), "ann").unwrap(), Some(41));

    let pinned = guest.with_pubkey(other).unwrap();
    assert_matches!(pinned.open_table("people").map(drop), Err(AdbError::Tampered(_)));
    assert_matches!(pinned.list_tables(), Err(AdbError::Tampered(_)));
}

#[test]
fn a_promotion_seals_the_tables_and_their_names() {
    let (_dir, path) = tmp_db();

    {
        let db = ArborDb::create(&path).unwrap();
        store(&db.open_table("users").unwrap(), "ann", 41);
        db.rename_table("users", "people").unwrap();
        store(&db.open_table("users").unwrap(), "bob", 30);

        // A handle kept across the promotion acts as the guest, which checks what it reads.
        let people = db.open_table("people").unwrap();
        let master = db.change_password("m").unwrap();
        master.add_user("alice", "alice", false).unwrap();

        assert_eq!(people.name(), "people");
        assert_eq!(load(&people, "ann").unwrap(), Some(41));
    }

    for name in ["master", "alice", "guest"] {
        let db = open_as(&path, name).unwrap();
        assert_eq!(db.list_tables().unwrap(), ["people", "users"], "{name}");
        assert_eq!(load(&db.open_table("people").unwrap(), "ann").unwrap(), Some(41));
        assert_eq!(load(&db.open_table("users").unwrap(), "bob").unwrap(), Some(30));
    }

    // It seals each a-node of each of them, whatever identifies its table.
    let raw = contents(&path);
    assert_eq!(raw["$inodes"].len(), raw["users"].len() + raw["$table-0"].len());
}

#[test]
fn a_user_and_a_group_leave_the_tables_that_have_another_name_too() {
    let (_dir, path) = tmp_db();

    {
        let (guest, master) = protected(&path);
        master.add_group("staff").unwrap();
        let alice = guest.with_authentication("alice", "alice").unwrap();

        let fill = || {
            let table = master.open_table("users").unwrap();
            store(&table, "kept", 1);
            let w = table.write().unwrap();
            w.set_acl("kept", AclClass::Group(String::from("staff")), Rights::Modify)
                .unwrap();
            w.commit().unwrap();

            store(&alice.open_table("users").unwrap(), "alice", 2);
        };

        // One table goes by another name than its identifier, and the other one has that identifier for its name.
        fill();
        master.rename_table("users", "people").unwrap();
        fill();

        master.remove_user("alice").unwrap();
        master.remove_group("staff").unwrap();
    }

    for user in ["bob", "guest"] {
        let db = open_as(&path, user).unwrap();

        for name in ["people", "users"] {
            let r = db.open_table(name).unwrap().read().unwrap();
            assert_eq!(r.load::<i64>("kept").unwrap(), Some(1), "{name}, {user}");
            assert!(r.groups("kept").unwrap().is_empty(), "{name}, {user}");
            assert!(!r.exists("alice").unwrap(), "{name}, {user}");
        }
    }
}

#[test]
fn an_altered_a_node_is_told_by_the_name_that_its_table_has() {
    let (_dir, path) = tmp_db();

    {
        let (_, master) = protected(&path);
        master.add_group("staff").unwrap();
        let table = master.open_table("users").unwrap();
        store(&table, "ann", 41);
        let w = table.write().unwrap();
        w.set_acl("ann", AclClass::Group(String::from("staff")), Rights::Access)
            .unwrap();
        w.commit().unwrap();
        master.rename_table("users", "people").unwrap();
    }

    {
        let db = Database::open(&path).unwrap();
        let txn = db.begin_write().unwrap();
        {
            // The entry of the file ends with the number: 41 becomes 40.
            let mut data = txn.open_table(TableDefinition::<u128, &[u8]>::new("users")).unwrap();
            let (akey, mut entry) = data
                .iter()
                .unwrap()
                .map(|row| row.unwrap())
                .map(|(akey, entry)| (akey.value(), entry.value().to_vec()))
                .find(|(_, entry)| entry.ends_with(&[41]))
                .unwrap();
            *entry.last_mut().unwrap() = 40;
            data.insert(akey, entry.as_slice()).unwrap();
        }
        txn.commit().unwrap();
    }

    const ALTERED: &str = "integrity check failed for an a-node in table 'people'";
    #[track_caller]
    fn assert_altered<T>(result: AdbResult<T>) {
        assert_matches!(result.map(drop), Err(AdbError::Tampered(message)) if message == ALTERED);
    }

    {
        let guest = ArborDb::open(&path).unwrap();
        assert_altered(load(&guest.open_table("people").unwrap(), "ann"));
    }

    let master = open_as(&path, "master").unwrap();
    let people = master.open_table("people").unwrap();
    assert_altered(load(&people, "ann"));

    let w = people.write().unwrap();
    assert_altered(w.load::<i64>("ann"));
    assert_altered(w.cp("ann", "copy"));
    drop(w);

    assert_altered(master.remove_group("staff"));

    // The table is deleted all the same.
    assert!(master.delete_table("people").unwrap());
}
