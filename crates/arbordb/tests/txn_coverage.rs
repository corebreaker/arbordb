//! Coverage for transaction branches: file-vs-directory mismatches, absent paths,
//! a root-scoped query below the index pattern's depth, the writes the root refuses,
//! relinks over absent and existing paths, reads of a table never written,
//! and index patterns through a file or over a directory.

use arbordb::{
    data::{Leaf, Scalar},
    entry::EntryKind,
    index::{IndexColumn, IndexDef},
    path::VPath,
    AdbError,
    ArborDb,
    Value,
};

use std::assert_matches;

#[test]
fn read_ops_distinguish_files_directories_and_absent_paths() {
    let db = ArborDb::create_in_memory().unwrap();
    let table = db.open_table("t").unwrap();

    {
        let w = table.write().unwrap();
        w.mkdir("dir").unwrap();
        w.store::<i64>("file", &5).unwrap();
        w.commit().unwrap();
    }

    let r = table.read().unwrap();

    // A whole-value read of a directory errors — a directory has no value of its own.
    assert!(r.load::<i64>("dir").is_err());
    assert!(r.load_value("dir").is_err());
    assert!(r.fetch::<Leaf<'static, i64>>("dir").is_err());

    #[cfg(feature = "serde")]
    assert!(r.load_serde_value::<i64>("dir").is_err());

    // `get` / `get_as` into a directory yield nothing rather than erroring.
    assert_eq!(r.get("dir", "x").unwrap(), None);
    assert_eq!(r.get_as::<i64>("dir", "x").unwrap(), None);

    // `ls` lists a directory, errors on a file, and errors on an absent path.
    assert_eq!(r.ls("dir").unwrap().len(), 0);
    assert!(r.ls("file").is_err());
    assert!(r.ls("missing").is_err());

    // A brand-new table's root directory is not materialized yet: listing it is empty.
    let fresh = db.open_table("fresh").unwrap();
    assert_eq!(fresh.read().unwrap().ls("").unwrap().len(), 0);
}

#[test]
fn storing_a_file_over_a_directory_replaces_it_and_cascades() {
    let db = ArborDb::create_in_memory().unwrap();
    let table = db.open_table("t").unwrap();

    {
        let w = table.write().unwrap();
        w.mkdir("d/sub").unwrap();
        // Storing a file where a directory sits replaces it, dropping the subtree.
        w.store::<i64>("d", &1).unwrap();
        w.commit().unwrap();
    }

    let r = table.read().unwrap();
    assert_eq!(r.kind("d").unwrap(), Some(EntryKind::File));
    assert_eq!(r.load::<i64>("d").unwrap(), Some(1));
    assert!(!r.exists("d/sub").unwrap());
}

#[cfg(feature = "derive")]
#[test]
fn a_rooted_query_below_the_index_pattern_depth_is_empty() {
    use arbordb::AData;

    #[derive(AData, Debug, Clone, PartialEq)]
    #[arbor(index(name = "by_age", columns(age)))]
    struct Profile {
        age: i64,
    }

    let db = ArborDb::create_in_memory().unwrap();
    let table = db.open_table("t").unwrap();
    table.create_indexes::<Profile>("members/*").unwrap();

    {
        let w = table.write().unwrap();
        w.store::<Profile>(
            "members/alice",
            &Profile {
                age: 30,
            },
        )
        .unwrap();
        w.commit().unwrap();
    }

    let r = table.read().unwrap();

    // The index pattern `members/*` is two segments deep; a view rooted three deep sits
    // below it, so the scan is scoped out entirely.
    let deep = r.rooted("members/alice/profile").unwrap();
    assert!(deep.find::<Profile>("by_age", &[]).unwrap().is_empty());
}

#[test]
fn the_root_is_never_stored_over_removed_relinked_or_copied() {
    let db = ArborDb::create_in_memory().unwrap();
    let table = db.open_table("t").unwrap();
    let w = table.write().unwrap();
    w.store::<i64>("file", &1).unwrap();

    // The root is the one directory every table has: no write replaces, removes, relinks or copies it.
    assert_matches!(
        w.store_value("", &Value::Leaf(Scalar::I64(1))),
        Err(AdbError::CannotAccess(_))
    );
    assert_matches!(w.store::<i64>("", &1), Err(AdbError::CannotAccess(_)));
    assert_matches!(w.rm(""), Err(AdbError::CannotAccess(_)));

    // A relink or a copy refuses the root as such, though the root also holds every path as a descendant.
    assert_matches!(w.mv("", "elsewhere"), Err(AdbError::CannotAccess(message)) if message == "cannot move the root");
    assert_matches!(w.mv("file", ""), Err(AdbError::CannotAccess(message)) if message == "cannot move onto the root");
    assert_matches!(w.cp("", "elsewhere"), Err(AdbError::CannotAccess(message)) if message == "cannot copy the root");
    assert_matches!(w.cp("file", ""), Err(AdbError::CannotAccess(message)) if message == "cannot copy onto the root");

    // Nor is an a-node copied onto itself.
    assert_matches!(w.cp("file", "file"), Err(AdbError::CannotAccess(_)));

    // Each refusal left the file as it was.
    assert_eq!(w.load::<i64>("file").unwrap(), Some(1));
}

#[test]
fn relinks_report_an_absent_source_and_replace_an_existing_target() {
    let db = ArborDb::create_in_memory().unwrap();
    let table = db.open_table("t").unwrap();
    let w = table.write().unwrap();
    w.store::<i64>("a", &1).unwrap();
    w.store::<i64>("b", &2).unwrap();
    w.store::<i64>("c", &3).unwrap();

    // An absent source, below a missing directory or not, is reported; removing it removes nothing.
    assert_matches!(w.mv("missing/x", "y"), Err(AdbError::ValueNotFound(_)));
    assert_matches!(w.mv("missing", "y"), Err(AdbError::ValueNotFound(_)));
    assert_matches!(w.cp("missing", "y"), Err(AdbError::ValueNotFound(_)));
    assert!(!w.rm("missing/x").unwrap());
    assert!(!w.rm("a/x").unwrap());

    // A move or a copy onto an existing path replaces what was there.
    w.mv("a", "b").unwrap();
    w.cp("b", "c").unwrap();
    assert!(!w.exists("a").unwrap());
    assert_eq!(w.load::<i64>("b").unwrap(), Some(1));
    assert_eq!(w.load::<i64>("c").unwrap(), Some(1));

    // A file has no children: nothing is made, moved or copied below one.
    assert!(w.mkdir("b/sub").is_err());
    assert!(w.mv("c", "b/inside").is_err());
    assert!(w.cp("c", "b/inside").is_err());
}

#[test]
fn reads_of_a_table_never_written_find_nothing() {
    let db = ArborDb::create_in_memory().unwrap();
    let r = db.open_table("t").unwrap().read().unwrap();

    // The root resolves, yet holds no entry: every read of it finds nothing.
    assert_eq!(r.load::<i64>("").unwrap(), None);
    assert_eq!(r.load_value("").unwrap(), None);
    assert!(r.fetch::<Leaf<'static, i64>>("").unwrap().is_none());
    assert_eq!(r.get("", "x").unwrap(), None);

    #[cfg(feature = "serde")]
    assert_eq!(r.load_serde_value::<i64>("").unwrap(), None);

    #[cfg(feature = "entry-timestamps")]
    assert_eq!(r.times("").unwrap(), None);

    // Below it, nothing resolves.
    assert!(r.fetch::<Leaf<'static, i64>>("missing").unwrap().is_none());
}

#[test]
fn a_table_whose_writer_stored_nothing_reads_as_empty() {
    let db = ArborDb::create_in_memory().unwrap();
    let table = db.open_table("t").unwrap();

    // A writer that only reads may create the table, but stores no root directory in it.
    {
        let w = table.write().unwrap();
        assert_eq!(w.load_value("x").unwrap(), None);
        w.commit().unwrap();
    }

    let r = table.read().unwrap();
    assert_eq!(r.load_value("a/b").unwrap(), None);
    assert_eq!(r.kind("").unwrap(), None);
}

#[test]
fn index_patterns_through_a_file_or_over_a_directory_index_no_value() {
    let db = ArborDb::create_in_memory().unwrap();
    let table = db.open_table("t").unwrap();
    let def = |name: &str, pattern: &str| {
        IndexDef::new(
            String::from(name),
            String::from(pattern),
            vec![IndexColumn::asc(VPath::root())],
            false,
        )
    };

    // An index over no data yet finds nothing.
    table.create_index(&def("early", "nums/*")).unwrap();
    assert!(table.read().unwrap().find::<i64>("early", &[]).unwrap().is_empty());

    {
        let w = table.write().unwrap();
        w.store::<i64>("file", &1).unwrap();
        w.store::<i64>("nums/a", &5).unwrap();
        w.mkdir("nums/sub").unwrap();
        w.commit().unwrap();
    }

    // A pattern that descends through a file matches nothing below it.
    table.create_index(&def("each", "file/*")).unwrap();
    table.create_index(&def("named", "file/x")).unwrap();

    // A pattern that matches a directory indexes it, but a query reads no value out of it.
    table.create_index(&def("nums", "nums/*")).unwrap();

    let r = table.read().unwrap();
    assert!(r.find::<i64>("each", &[]).unwrap().is_empty());
    assert!(r.find::<i64>("named", &[]).unwrap().is_empty());
    assert_eq!(r.find::<i64>("nums", &[]).unwrap(), vec![5]);
}
