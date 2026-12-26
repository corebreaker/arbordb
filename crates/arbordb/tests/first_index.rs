//! The first index of a database, registered while another thread writes:
//! each write that begins once the index is there keeps it in step with the data.
//!
//! A mutation reads the registry of the indexes only where a mark, kept in memory, tells that the database holds one.
//! The registration of the first index sets that mark before it commits, since its commit lets the next writer in:
//! one that found no mark would maintain no index, and nothing would tell.
//!
//! That writer has little time to come in, between the commit and the end of the registration:
//! left to chance, it would meet a mark set too late once in thousands of registrations.
//! So the allocator of these tests has the thread that registers the index give way to it:
//! that thread frees memory as it ends its commit, its write lock released, and waits there for the write to end.

use arbordb::{
    data::MapMut,
    index::{AIndexed, IndexColumn, IndexDef},
    path::VPath,
    txn::WriteTxn,
    AdbError,
    AdbResult,
    ArborDb,
    Table,
};

use std::{
    alloc::{GlobalAlloc, Layout, System},
    assert_matches,
    cell::Cell,
    collections::BTreeMap,
    sync::atomic::{AtomicBool, Ordering},
    thread,
    time::{Duration, Instant},
};

/// The allocator of the system, except that a thread may give way to a write of another one:
/// it then waits [`A_WHILE`] for that write to end, each time that it frees a block of memory.
struct GivingWay;

thread_local! {
    /// The write that this thread gives way to, if any: whether it is under way.
    static GIVES_WAY_TO: Cell<Option<&'static AtomicBool>> = const { Cell::new(None) };
}

/// How long a thread waits for a write at most, as it frees a block:
/// while it still holds the write lock, that write cannot end.
const A_WHILE: Duration = Duration::from_micros(200);

// SAFETY: each call goes to the allocator of the system as it came, and what follows it allocates nothing.
unsafe impl GlobalAlloc for GivingWay {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        // SAFETY: the caller keeps the promises of `alloc`.
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, block: *mut u8, layout: Layout) {
        // SAFETY: the caller keeps the promises of `dealloc`, on a block that `alloc` took from the system.
        unsafe { System.dealloc(block, layout) };

        if let Some(write) = GIVES_WAY_TO.get() {
            let freed = Instant::now();

            while write.load(Ordering::Acquire) && freed.elapsed() < A_WHILE {
                thread::yield_now();
            }
        }
    }
}

#[global_allocator]
static ALLOCATOR: GivingWay = GivingWay;

/// A user: an age, which the index keys.
type User = BTreeMap<String, i64>;

/// A type that declares the index [`by_age`].
struct Users;

impl AIndexed for Users {
    fn index_defs(pattern: &str) -> Vec<IndexDef> {
        vec![by_age(pattern)]
    }
}

/// The pattern of the indexed users.
const USERS: &str = "users/*";

/// A call that registers the index of a table.
type Registration = fn(&Table) -> AdbResult<()>;

/// Each call that registers an index.
const REGISTRATIONS: [(&str, Registration); 4] = [
    ("create_index", |table| table.create_index(&by_age(USERS))),
    ("ensure_index", |table| table.ensure_index(&by_age(USERS))),
    ("create_indexes", |table| table.create_indexes::<Users>(USERS)),
    ("ensure_indexes", |table| table.ensure_indexes::<Users>(USERS)),
];

/// The unique index `by_age` over the users that `pattern` selects.
fn by_age(pattern: &str) -> IndexDef {
    let columns = vec![IndexColumn::asc(VPath::root().child_name("age"))];

    IndexDef::new(String::from("by_age"), String::from(pattern), columns, true)
}

fn user(age: i64) -> User {
    BTreeMap::from([(String::from("age"), age)])
}

/// The table `t` of `db`, a new database: two users, `ann` (30) and `bob` (40), and `archive/fay` (60) beside them.
fn users(db: &ArborDb) -> Table {
    let table = db.open_table("t").unwrap();

    let w = table.write().unwrap();
    for (path, age) in [("users/ann", 30), ("users/bob", 40), ("archive/fay", 60)] {
        w.store(path, &user(age)).unwrap();
    }
    w.commit().unwrap();

    table
}

/// Registers the index of `table` through `register`, while another thread waits to see it there, then runs `write`,
/// to which this one gives way. `under_way`, which tells so, serves one test alone.
fn register_before_a_write(
    table: &Table,
    register: Registration,
    under_way: &'static AtomicBool,
    write: impl FnOnce() + Send,
) {
    thread::scope(|scope| {
        scope.spawn(|| {
            let started = Instant::now();
            while !table.has_index("by_age").unwrap() {
                assert!(started.elapsed() < Duration::from_secs(60), "the index never came");
                thread::yield_now();
            }

            under_way.store(true, Ordering::Release);
            write();
            under_way.store(false, Ordering::Release);
        });

        GIVES_WAY_TO.set(Some(under_way));
        let registered = register(table);
        GIVES_WAY_TO.set(None);

        registered.unwrap();
    });
}

/// Asserts that the index of `table` holds what its data implies.
#[track_caller]
fn assert_in_step(table: &Table, case: &str) {
    let report = table.check_index("by_age").unwrap();

    assert!(report.is_sound(), "{case}: {report:?}");
}

/// What another thread writes, in a transaction of its own.
type Write = fn(&WriteTxn);

#[test]
fn each_write_that_begins_once_the_first_index_is_registered_keeps_it_in_step() {
    static UNDER_WAY: AtomicBool = AtomicBool::new(false);

    let writes: [(&str, Write); 9] = [
        ("a value stored", |w| w.store("users/eve", &user(35)).unwrap()),
        ("a value stored whose key another one holds", |w| {
            assert_matches!(w.store("users/eve", &user(30)), Err(AdbError::UniqueViolation { .. }));
        }),
        ("a value replaced", |w| w.store("users/ann", &user(45)).unwrap()),
        ("a value edited", |w| {
            let ann: MapMut<'_, i64> = w.fetch_mut("users/ann").unwrap().unwrap();
            ann.insert("age", &45).unwrap();
        }),
        ("a value removed", |w| assert!(w.rm("users/bob").unwrap())),
        ("a value moved in", |w| w.mv("archive/fay", "users/fay").unwrap()),
        ("a value moved out", |w| w.mv("users/bob", "archive/bob").unwrap()),
        ("a value copied in", |w| w.cp("archive/fay", "users/fay").unwrap()),
        ("a directory created", |w| w.mkdir("users/team").unwrap()),
    ];

    for (call, register) in REGISTRATIONS {
        for (what, write) in writes {
            let table = users(&ArborDb::create_in_memory().unwrap());

            register_before_a_write(&table, register, &UNDER_WAY, || {
                let w = table.write().unwrap();
                write(&w);
                w.commit().unwrap();
            });

            assert_in_step(&table, &format!("{call}, {what}"));
        }
    }
}

#[cfg(feature = "permissions")]
#[test]
fn a_user_removed_once_the_first_index_is_registered_takes_its_entries_with_it() {
    static UNDER_WAY: AtomicBool = AtomicBool::new(false);

    for (call, register) in REGISTRATIONS {
        let master = ArborDb::create_in_memory()
            .unwrap()
            .change_password("master-pw")
            .unwrap();
        master.add_user("bob", "bob-pw", true).unwrap();
        let table = users(&master);

        let w = table.write().unwrap();
        w.chown("users/bob", "bob").unwrap();
        w.commit().unwrap();

        register_before_a_write(&table, register, &UNDER_WAY, || master.remove_user("bob").unwrap());

        assert_in_step(&table, call);
    }
}
