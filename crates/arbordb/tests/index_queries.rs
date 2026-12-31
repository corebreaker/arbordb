//! The five ways to run an index query: [`run`](IndexQuery::run), which loads each entity that it finds,
//! and [`run_keys`](IndexQuery::run_keys), [`run_paths`](IndexQuery::run_paths),
//! [`run_entries`](IndexQuery::run_entries) and [`count`](IndexQuery::count), which load none.
//!
//! They find the same entities, in the same order: those that hold a value, at or under the scope of the query,
//! whose columns it matches, by their first ones and by the range of the next one, up to its limit.
//! The last four answer from the rows of the index, which hold the names that lead to its entities.
//! Those of an index that ArborDb 1.0 created hold none, until a repair gives them some:
//! a query that needs them then finds them down the directories. Each test runs over both.
//!
//! What a corrupted row, or a corrupted value, has them answer is told in `corrupted_entries.rs`,
//! which accesses they record in `timestamps.rs`, and what each user finds in `query_rights.rs`.

mod older_indexes;

use std::{
    assert_matches,
    cmp::Ordering,
    collections::BTreeMap,
    iter::zip,
    mem::discriminant,
    net::{Ipv4Addr, Ipv6Addr, SocketAddrV4, SocketAddrV6},
    ops::{
        Bound::{self, Excluded, Included, Unbounded},
        RangeBounds,
    },
    path::Path,
    time::Duration,
};

use redb::{Database, ReadableDatabase, ReadableTable, TableDefinition};
use tempfile::TempDir;

use arbordb::{
    data::{MapMut, Scalar},
    entry::{Entry, EntryKind},
    index::{Direction, IndexColumn, IndexDef, Nulls},
    path::{APath, VPath},
    txn::{FoundEntry, IndexQuery, RootedRead, RootedWrite, WriteTxn},
    AKey,
    AdbError,
    AdbResult,
    ArborDb,
    Durability,
    Table,
    Value,
};

/// A value: its integer fields, by their names.
type Fields = BTreeMap<String, i64>;

fn fields(fields: &[(&str, i64)]) -> Fields {
    fields.iter().map(|&(name, n)| (String::from(name), n)).collect()
}

fn path(text: &str) -> APath {
    APath::parse(text).unwrap()
}

/// A column that reads the field `name`, in ascending order.
fn asc(name: &str) -> IndexColumn {
    IndexColumn::asc(VPath::root().child_name(name))
}

/// A column that reads the field `name`, in descending order.
fn desc(name: &str) -> IndexColumn {
    IndexColumn::desc(VPath::root().child_name(name))
}

fn index(name: &str, pattern: &str, columns: Vec<IndexColumn>) -> IndexDef {
    IndexDef::new(String::from(name), String::from(pattern), columns, false)
}

/// The table `t` of a database of its own, with the indexes `defs`, over no value yet.
/// The rows of the indexes hold names, or none where they are `older`, as those of ArborDb 1.0.
fn indexed(defs: &[IndexDef], older: bool) -> (TempDir, Table) {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("db.redb");

    {
        let table = ArborDb::create(&file).unwrap().open_table("t").unwrap();
        for def in defs {
            table.create_index(def).unwrap();
        }
    }

    if older {
        older_indexes::forget_names(&file, &defs.iter().map(IndexDef::unique).collect::<Vec<_>>());
    }

    let table = ArborDb::open(&file).unwrap().open_table("t").unwrap();

    (dir, table)
}

/// Stores `values` in `table`, each at its path, and commits them.
fn store(table: &Table, values: &[(&str, &[(&str, i64)])]) {
    let w = table.write().unwrap();
    for (path, value) in values {
        w.store(*path, &fields(value)).unwrap();
    }

    w.commit().unwrap();
}

/// A view of a transaction: what a query runs through, and what tells by other calls what the query is to find.
trait View {
    fn query(&self, index: &str) -> IndexQuery<'_>;
    fn root(&self) -> &APath;
    fn kind(&self, path: &APath) -> Option<EntryKind>;
    fn ls(&self, path: &APath) -> Vec<Entry>;
    fn key_of(&self, path: &APath) -> AKey;
    fn load(&self, path: &APath) -> Fields;
}

/// Implements [`View`] for `$view`, by its own calls of the same names.
macro_rules! view {
    ($view:ident) => {
        impl View for $view<'_> {
            fn query(&self, index: &str) -> IndexQuery<'_> {
                self.query(index)
            }

            fn root(&self) -> &APath {
                self.root()
            }

            fn kind(&self, path: &APath) -> Option<EntryKind> {
                self.kind(path).unwrap()
            }

            fn ls(&self, path: &APath) -> Vec<Entry> {
                self.ls(path).unwrap()
            }

            fn key_of(&self, path: &APath) -> AKey {
                self.key_of(path).unwrap().unwrap()
            }

            fn load(&self, path: &APath) -> Fields {
                self.load(path).unwrap().unwrap()
            }
        }
    };
}

view!(RootedRead);
view!(RootedWrite);

/// Each file at or below `path`, with its value, as the directories lead there.
fn files(view: &impl View, path: APath) -> Vec<(APath, Fields)> {
    match view.kind(&path) {
        None => Vec::new(),
        Some(EntryKind::File) => {
            let value = view.load(&path);

            vec![(path, value)]
        }
        Some(EntryKind::Dir) => view
            .ls(&path)
            .iter()
            .flat_map(|entry| files(view, path.child_name(entry.name())))
            .collect(),
    }
}

/// Whether `pattern` selects the value at `path`.
fn selects(pattern: &str, path: &APath) -> bool {
    let segments = pattern.split('/').collect::<Vec<_>>();

    segments.len() == path.len() && zip(segments, path.names()).all(|(segment, name)| segment == "*" || segment == name)
}

/// What each column of `def` reads in `value`: the field at its path, else at the first of its aliases that is there.
fn columns(def: &IndexDef, value: &Fields) -> Vec<Scalar> {
    let read = |column: &IndexColumn| {
        std::iter::once(column.path())
            .chain(column.aliases())
            .find_map(|path| value.get(&path.to_string()))
            .map_or(Scalar::Null, |&n| Scalar::I64(n))
    };

    def.columns().iter().map(read).collect()
}

/// The number that a column holds: a `Null` stands before any one, as `None` does.
fn number(column: &Scalar) -> Option<i64> {
    match column {
        Scalar::I64(n) => Some(*n),
        _ => None,
    }
}

/// The bounds that a query gives the column that follows its prefix: the lower one, then the upper one.
type Bounds = (Bound<Scalar>, Bound<Scalar>);

/// Whether a query that gives `bounds` to `column` finds what holds it.
fn stands_within(column: &Scalar, (lower, upper): &Bounds) -> bool {
    let bounds = (lower.as_ref().map(number), upper.as_ref().map(number));

    // An open side goes down to the numbers alone, below one of them.
    let is_a_number_needed = matches!(bounds, (Unbounded, Included(Some(_)) | Excluded(Some(_))));

    bounds.contains(&number(column)) && (number(column).is_some() || !is_a_number_needed)
}

/// Whether the entry of `a`, by the columns of `def`, may stand before that of `b`.
fn in_order(def: &IndexDef, a: &[Scalar], b: &[Scalar]) -> bool {
    let order = zip(def.columns(), zip(a, b))
        .map(|(column, (a, b))| match column.direction() {
            Direction::Asc => number(a).cmp(&number(b)),
            Direction::Desc => number(b).cmp(&number(a)),
        })
        .find(|order| order.is_ne());

    order.unwrap_or(Ordering::Equal).is_le()
}

/// The path of each of `entries`, with the values of its columns.
fn told(entries: &[FoundEntry]) -> Vec<(APath, Vec<Scalar>)> {
    entries
        .iter()
        .map(|entry| (entry.path().clone(), entry.columns().to_vec()))
        .collect()
}

/// What a query asks for.
struct Asked {
    /// The first columns of its entities.
    prefix: Vec<Scalar>,
    /// The bounds of the next one.
    bounds: Bounds,
    /// How many of them it finds at most, where it has a limit.
    limit:  usize,
}

/// Runs in each way the query of `view` on the index of `def` for the entities at or under `scope`, and for what
/// `asked` tells, and asserts that it finds what the directories lead to: all of it, then as many as its limit alone.
/// Returns how many it finds without a limit.
#[track_caller]
fn assert_found(view: &impl View, def: &IndexDef, scope: &APath, asked: &Asked) -> usize {
    let Asked {
        prefix,
        bounds,
        limit,
    } = asked;
    let query = || {
        view.query(def.name())
            .prefixed(prefix)
            .range(bounds.clone())
            .under(scope.clone())
    };
    let what = format!(
        "'{}' in '{}', under '{scope}', from {prefix:?}, then {bounds:?}, {limit} at most",
        def.name(),
        view.root()
    );

    // Its entries are those of the files that its pattern selects there, in its order.
    let expected = files(view, APath::root())
        .into_iter()
        .filter(|(path, _)| selects(def.pattern(), &view.root().join(path)))
        .filter(|(path, _)| path.names().starts_with(scope.names()))
        .map(|(path, value)| (path, columns(def, &value)))
        .filter(|(_, columns)| columns.starts_with(prefix))
        .filter(|(_, columns)| {
            columns
                .get(prefix.len())
                .is_none_or(|column| stands_within(column, bounds))
        });
    let by_path = |entries: &mut Vec<(APath, Vec<Scalar>)>| entries.sort_by_key(|(path, _)| path.to_string());
    let mut expected = expected.collect::<Vec<_>>();
    by_path(&mut expected);

    let mut entries = told(&query().run_entries().unwrap());
    assert!(entries.is_sorted_by(|(_, a), (_, b)| in_order(def, a, b)), "{what}");

    let mut found = entries.clone();
    by_path(&mut found);
    assert_eq!(found, expected, "{what}");

    // Each way finds these, in the same order,
    assert_each_way(&query, view, &entries, &what);
    assert_each_way(
        &|| query().limit(*limit),
        view,
        &entries[..entries.len().min(*limit)],
        &what,
    );

    // and from the last one to the first.
    let backward = || query().reversed();
    entries.reverse();
    assert_each_way(&backward, view, &entries, &what);
    assert_each_way(
        &|| backward().limit(*limit),
        view,
        &entries[..entries.len().min(*limit)],
        &what,
    );

    entries.len()
}

/// Asserts that each way to run `query`, through `view`, finds `entries`, and no other, in the same order.
#[track_caller]
fn assert_each_way<'v>(
    query: &impl Fn() -> IndexQuery<'v>,
    view: &impl View,
    entries: &[(APath, Vec<Scalar>)],
    what: &str,
) {
    let paths = entries.iter().map(|(path, _)| path.clone()).collect::<Vec<_>>();
    let keys = paths.iter().map(|path| view.key_of(path)).collect::<Vec<_>>();
    let values = paths.iter().map(|path| view.load(path)).collect::<Vec<_>>();

    let found = query().run_entries().unwrap();
    assert_eq!(told(&found), entries, "{what}");
    assert_eq!(found.iter().map(FoundEntry::key).collect::<Vec<_>>(), keys, "{what}");
    assert_eq!(query().run_keys().unwrap(), keys, "{what}");
    assert_eq!(query().run_paths().unwrap(), paths, "{what}");
    assert_eq!(query().run::<Fields>().unwrap(), values, "{what}");
    assert_eq!(query().count().unwrap(), entries.len(), "{what}");
}

/// A generator of numbers, a splitmix64: it draws the same ones each time.
struct Draw(u64);

impl Draw {
    /// A number below `bound`.
    fn below(&mut self, bound: usize) -> usize {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);

        let mut drawn = self.0;
        drawn = (drawn ^ (drawn >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        drawn = (drawn ^ (drawn >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);

        ((drawn ^ (drawn >> 31)) % bound as u64) as usize
    }

    /// One of `items`.
    fn of<T: Copy>(&mut self, items: &[T]) -> T {
        items[self.below(items.len())]
    }

    /// A path where a change puts a value, among a few. A directory may stand there, or a value on the way there.
    fn path(&mut self) -> APath {
        let team = self.of(&["users", "staff"]);

        path(&match self.below(16) {
            0 => String::from(team),
            1..3 => String::from(self.of(&["note", "memo"])),
            3..9 => format!("{team}/{}", self.of(&["ann", "bob", "cid"])),
            _ => format!(
                "{team}/{}/pets/{}",
                self.of(&["ann", "dan"]),
                self.of(&["rex", "tom", "zoe"])
            ),
        })
    }

    /// The path of one of `values`, or of a directory that leads to one. Any path where there is none.
    fn place(&mut self, values: &[(APath, Fields)]) -> APath {
        if values.is_empty() {
            return self.path();
        }

        let mut place = values[self.below(values.len())].0.clone();
        while place.len() > 1 && self.below(3) == 0 {
            place = place.parent().unwrap();
        }

        place
    }

    /// A value, each field of which may be missing. Several values have the same fields, but for a `code`, a rare one.
    fn fields(&mut self) -> Fields {
        let mut value = fields(&[("id", self.below(1_000) as i64)]);

        for (name, bound, often) in [("age", 4, 3), ("years", 4, 2), ("rank", 3, 3), ("code", 40, 1)] {
            if self.below(4) < often {
                value.insert(String::from(name), self.below(bound) as i64);
            }
        }

        value
    }

    /// The columns of an entry of `def`: those of one of `values`, or of none of them.
    fn columns(&mut self, def: &IndexDef, values: &[(APath, Fields)]) -> Vec<Scalar> {
        let value = match self.below(values.len() + 1) {
            0 => self.fields(),
            n => values[n - 1].1.clone(),
        };

        columns(def, &value)
    }

    /// The first columns of an entry of `def`, up to as many as it has, or none,
    /// then the bounds of the next one, where there is one: half of the time, they leave it open.
    fn asked(&mut self, def: &IndexDef, values: &[(APath, Fields)]) -> Asked {
        let mut prefix = self.columns(def, values);
        prefix.truncate(self.below(prefix.len() + 1));

        let mut bounds = (Unbounded, Unbounded);
        if prefix.len() < def.columns().len() && self.below(2) == 0 {
            let mut scalars = [(); 2].map(|()| self.columns(def, values)[prefix.len()].clone());

            // The lower one may stand above the upper one, but not too often: nothing stands between them.
            if self.below(4) > 0 {
                scalars.sort_by_key(number);
            }

            let bound = |scalar| match self.below(3) {
                0 => Unbounded,
                1 => Included(scalar),
                _ => Excluded(scalar),
            };
            bounds = scalars.map(bound).into();
        }

        Asked {
            prefix,
            bounds,
            limit: self.below(4),
        }
    }
}

/// Makes a change drawn at random in `w`, unless what is there refuses it: it then changes nothing.
fn change(w: &WriteTxn, draw: &mut Draw) {
    let place = draw.place(&files(&w.rooted("").unwrap(), APath::root()));

    let _ = match draw.below(20) {
        0..8 => w.store(draw.path(), &draw.fields()),
        8..11 => w.fetch_mut::<MapMut<'_, i64>>(place).and_then(|value| match value {
            Some(value) => value.insert("age", &(draw.below(4) as i64)),
            None => Ok(()),
        }),
        11..13 => w.rm(place).map(drop),
        13..16 => w.mv(place, draw.path()),
        16..18 => w.cp(place, draw.path()),
        _ => w.mkdir(draw.path()),
    };
}

/// The indexes of [`every_way_to_run_a_query_finds_what_the_directories_lead_to`]: patterns of each length,
/// with a wildcard at each place, columns in both orders, one of them with an alias, and both forms of unique index.
fn assorted() -> [IndexDef; 7] {
    let unique = |name: &str, pattern: &str, column: IndexColumn| {
        IndexDef::new(String::from(name), String::from(pattern), vec![column], true)
    };
    let aged = |column: IndexColumn| column.with_alias(VPath::root().child_name("years"));

    [
        index("users", "users/*", vec![aged(asc("age"))]),
        index("all", "*/*", vec![aged(desc("age")), asc("rank")]),
        index("pets", "*/*/pets/*", vec![desc("rank"), asc("id")]),
        index("rexes", "*/ann/*/rex", vec![asc("age")]),
        index("tops", "*", vec![asc("age")]),
        unique("codes", "*/*", asc("code")),
        unique("ann", "users/ann", desc("age")).with_nulls(Nulls::NotDistinct),
    ]
}

#[test]
fn every_way_to_run_a_query_finds_what_the_directories_lead_to() {
    for older in [false, true] {
        let defs = assorted();
        let (_dir, table) = indexed(&defs, older);
        let mut draw = Draw(12);
        let mut found = [0; 7];
        let (mut in_a_range, mut past_a_limit) = (0, 0);

        // Runs a few queries, drawn at random, in views of a transaction, drawn as well.
        macro_rules! queries {
            ($txn:ident, $count:expr) => {
                for _ in 0..$count {
                    let at = draw.below(defs.len());
                    let view = $txn
                        .rooted(draw.of(&["", "", "users", "users/ann", "staff"]))
                        .unwrap();
                    let scope = path(draw.of(&[
                        "",
                        "",
                        "users",
                        "ann",
                        "users/bob",
                        "users/ann/pets",
                        "pets/rex",
                        "x",
                    ]));

                    let asked = draw.asked(&defs[at], &files(&view, APath::root()));

                    let count = assert_found(&view, &defs[at], &scope, &asked);

                    found[at] += count;
                    past_a_limit += count.saturating_sub(asked.limit);
                    if asked.bounds != (Unbounded, Unbounded) {
                        in_a_range += count;
                    }
                }
            };
        }

        for _ in 0..150 {
            let w = table.write().unwrap().with_durability(Durability::None);
            for _ in 0..4 {
                change(&w, &mut draw);
                change(&w, &mut draw);
                queries!(w, 4);
            }

            // A transaction that is dropped leaves the indexes as it found them.
            if draw.below(4) > 0 {
                w.commit().unwrap();
            }

            let r = table.read().unwrap();
            queries!(r, 8);
        }

        // Each index was asked for something, and is in step.
        assert!(found.iter().all(|&found| found >= 10), "{found:?}");
        for def in &defs {
            assert!(table.check_index(def.name()).unwrap().is_sound(), "{}", def.name());
        }

        // A repair, which gives names to the rows that hold none, changes no answer.
        for def in &defs {
            assert!(table.repair_index(def.name()).unwrap().is_sound(), "{}", def.name());
        }

        let r = table.read().unwrap();
        queries!(r, 100);

        // The ranges found something, and the limits left something out.
        assert!(in_a_range >= 30 && past_a_limit >= 30, "{in_a_range}, {past_a_limit}");
    }
}

/// The table of [`indexed`], whose one index, `by_age`, orders the values at `users/*` by their age, then their rank,
/// over three of them, and two other ones.
fn users(older: bool) -> (TempDir, Table) {
    let by_age = index("by_age", "users/*", vec![asc("age"), desc("rank")]);
    let (dir, table) = indexed(&[by_age], older);

    store(
        &table,
        &[
            ("users/ann", &[("age", 40), ("rank", 1)]),
            ("users/bob", &[("age", 30), ("rank", 2)]),
            ("users/cid", &[("age", 40), ("rank", 3)]),
            ("staff/dan", &[("age", 50), ("rank", 4)]),
            ("users/eve/profile", &[("age", 60), ("rank", 5)]),
        ],
    );

    (dir, table)
}

/// The scalars of `numbers`, as the columns of an entry hold them.
fn numbers(numbers: &[i64]) -> Vec<Scalar> {
    numbers.iter().copied().map(Scalar::I64).collect()
}

/// The texts of `paths`.
fn texts(paths: Vec<APath>) -> Vec<String> {
    paths.iter().map(APath::to_string).collect()
}

#[test]
fn a_query_tells_where_each_value_stands_and_what_its_columns_hold() {
    for older in [false, true] {
        let (_dir, table) = users(older);
        let r = table.read().unwrap();
        let by_age = || r.query("by_age");

        assert_eq!(
            texts(by_age().run_paths().unwrap()),
            ["users/bob", "users/cid", "users/ann"]
        );
        assert_eq!(by_age().count().unwrap(), 3);
        assert_eq!(
            told(&by_age().prefixed(&numbers(&[40])).reversed().run_entries().unwrap()),
            [
                (path("users/ann"), numbers(&[40, 1])),
                (path("users/cid"), numbers(&[40, 3])),
            ]
        );
        assert_eq!(by_age().prefixed(&numbers(&[40, 3])).count().unwrap(), 1);
        assert!(by_age().prefixed(&numbers(&[50])).run_paths().unwrap().is_empty());

        // Each path leads to its value, one field of which is then read alone.
        for path in by_age().run_paths().unwrap() {
            assert!(r.get(&path, "rank").unwrap().is_some());
        }

        // The entries of a directory follow it wherever it goes, within a transaction and past it.
        let w = table.write().unwrap();
        w.mv("users", "people").unwrap();
        assert_eq!(w.query("by_age").count().unwrap(), 0);
        w.rm("people/cid").unwrap();
        w.mv("people", "users").unwrap();
        w.cp("staff/dan", "users/dan").unwrap();
        w.mv("users/bob", "users/zoe").unwrap();

        let now = ["users/zoe", "users/ann", "users/dan"];
        assert_eq!(texts(w.query("by_age").run_paths().unwrap()), now);
        w.commit().unwrap();

        let r = table.read().unwrap();
        assert_eq!(texts(r.query("by_age").run_paths().unwrap()), now);
    }
}

#[test]
fn a_query_tells_the_key_of_each_value_which_leads_to_it_wherever_it_is_moved() {
    for older in [false, true] {
        let (_dir, table) = users(older);

        // Those of `bob`, `cid` and `ann`, in the order of the index, whether they come alone or with the rest.
        let r = table.read().unwrap();
        let keys = r.query("by_age").run_keys().unwrap();
        let paths = ["users/bob", "users/cid", "users/ann"];
        assert_eq!(keys, paths.map(|path| r.key_of(path).unwrap().unwrap()));

        let entries = r.query("by_age").run_entries().unwrap();
        assert_eq!(
            entries.into_iter().map(FoundEntry::into_parts).collect::<Vec<_>>(),
            [
                (keys[0], path("users/bob"), numbers(&[30, 2])),
                (keys[1], path("users/cid"), numbers(&[40, 3])),
                (keys[2], path("users/ann"), numbers(&[40, 1])),
            ]
        );

        // A view finds the same ones by the same keys, which are relative to nothing.
        let view = r.rooted("users").unwrap();
        assert_eq!(view.query("by_age").run_keys().unwrap(), keys);
        assert_eq!(view.query("by_age").under(path("cid")).run_keys().unwrap(), keys[1..2]);
        drop(r);

        let w = table.write().unwrap();
        w.mv("users/bob", "staff/bob").unwrap();
        w.mv("users", "people").unwrap();
        w.rm("people/ann").unwrap();
        assert!(w.query("by_age").run_keys().unwrap().is_empty());

        let ages = keys.iter().map(|&key| w.get(key, "age").unwrap());
        assert_eq!(
            ages.collect::<Vec<_>>(),
            [Some(Scalar::I64(30)), Some(Scalar::I64(40)), None]
        );
        w.commit().unwrap();

        // The index finds a value that comes back by the key that it had.
        let w = table.write().unwrap();
        w.mv("staff/bob", "users/rob").unwrap();
        assert_eq!(w.query("by_age").run_keys().unwrap(), keys[..1]);
    }
}

/// The paths that `query` finds, once told by each way to run it that they are as many.
#[track_caller]
fn found<'v>(query: impl Fn() -> IndexQuery<'v>) -> Vec<String> {
    let paths = query().run_paths().unwrap();
    assert_eq!(query().run::<Fields>().unwrap().len(), paths.len());
    assert_eq!(query().run_keys().unwrap().len(), paths.len());
    assert_eq!(query().run_entries().unwrap().len(), paths.len());
    assert_eq!(query().count().unwrap(), paths.len());

    texts(paths)
}

#[test]
fn a_range_bounds_the_values_of_the_column_that_follows_the_prefix() {
    let n = Scalar::I64;

    // The bounds given to the days of the team 1, then what stands there, from the first day to the last.
    let cases: [(Bounds, &[&str]); 16] = [
        ((Included(n(10)), Excluded(n(30))), &["a", "b"]),
        ((Included(n(10)), Included(n(30))), &["a", "b", "c"]),
        ((Excluded(n(10)), Included(n(30))), &["b", "c"]),
        ((Excluded(n(10)), Excluded(n(30))), &["b"]),
        ((Included(n(15)), Excluded(n(25))), &["b"]),
        ((Included(n(20)), Included(n(20))), &["b"]),
        ((Included(n(20)), Excluded(n(20))), &[]),
        ((Excluded(n(30)), Unbounded), &[]),
        // The lower bound is above the upper one.
        ((Included(n(30)), Included(n(10))), &[]),
        // A side left open goes as far as the days do: a value with none has a `Null`, below them all,
        ((Included(n(20)), Unbounded), &["b", "c"]),
        ((Unbounded, Excluded(n(20))), &["a"]),
        // which a range finds where it begins or ends there, unless it bounds nothing.
        ((Included(Scalar::Null), Excluded(n(20))), &["dayless", "a"]),
        ((Excluded(Scalar::Null), Unbounded), &["a", "b", "c"]),
        ((Unbounded, Included(Scalar::Null)), &["dayless"]),
        ((Unbounded, Excluded(Scalar::Null)), &[]),
        ((Unbounded, Unbounded), &["dayless", "a", "b", "c"]),
    ];

    for older in [false, true] {
        let defs = [
            index("up", "*", vec![asc("team"), asc("day")]),
            index("down", "*", vec![asc("team"), desc("day")]),
        ];
        let (_dir, table) = indexed(&defs, older);
        store(
            &table,
            &[
                ("a", &[("team", 1), ("day", 10)]),
                ("b", &[("team", 1), ("day", 20)]),
                ("c", &[("team", 1), ("day", 30)]),
                ("dayless", &[("team", 1)]),
                ("d", &[("team", 2), ("day", 20)]),
                ("e", &[("team", 3)]),
            ],
        );

        let r = table.read().unwrap();
        for (bounds, expected) in &cases {
            let days = |index| r.query(index).prefixed(&[n(1)]).range(bounds.clone());

            // The bounds compare the values, whatever the direction of the column, which orders the results alone.
            assert_eq!(found(|| days("up")), *expected, "{bounds:?}");
            assert_eq!(found(|| days("down").reversed()), *expected, "{bounds:?}");

            let backward = expected.iter().copied().rev().collect::<Vec<_>>();
            assert_eq!(found(|| days("up").reversed()), backward, "{bounds:?}");
            assert_eq!(found(|| days("down")), backward, "{bounds:?}");
        }

        // The forms that Rust gives a range, on the first column.
        let query = || r.query("up");
        assert_eq!(found(|| query().range(n(2)..)), ["d", "e"]);
        assert_eq!(found(|| query().range(..n(2))), ["dayless", "a", "b", "c"]);
        assert_eq!(found(|| query().range(n(2)..=n(3))), ["d", "e"]);
        assert_eq!(found(|| query().range(&n(2)..&n(3))), ["d"]);

        // The last one stands alone, and bounds the column that follows the prefix, whichever is given first.
        assert_eq!(found(|| query().range(n(3)..).range(n(2)..n(3))), ["d"]);
        assert_eq!(found(|| query().range(n(3)..).range(..)).len(), 6);
        assert_eq!(found(|| query().range(n(20)..).prefixed(&[n(1)])), ["b", "c"]);
    }
}

#[test]
fn a_range_keeps_to_the_scalars_of_one_type_unless_it_begins_at_a_null() {
    let scalars = extremes();
    let defs = [("up", asc("x")), ("down", desc("x"))].map(|(name, column)| index(name, "*", vec![column]));
    let (_dir, table) = indexed(&defs, false);

    let w = table.write().unwrap();
    for (at, scalar) in scalars.iter().enumerate() {
        let value = Value::Node(BTreeMap::from([(String::from("x"), Value::Leaf(scalar.clone()))]));
        w.store_value(at.to_string(), &value).unwrap();
    }
    w.commit().unwrap();

    // Asserts that a range finds the scalars at the positions `expected`, in a column of either direction.
    let r = table.read().unwrap();
    let assert_range = |bounds: (Bound<&Scalar>, Bound<&Scalar>), expected: &[usize]| {
        let expected = expected.iter().map(usize::to_string).collect::<Vec<_>>();
        let up = r.query("up").range(bounds).run_paths().unwrap();
        let down = r.query("down").range(bounds).reversed().run_paths().unwrap();

        assert_eq!(texts(up), expected, "{bounds:?}");
        assert_eq!(texts(down), expected, "{bounds:?}");
    };

    let is_of_one_type = |a: usize, b: usize| match (&scalars[a], &scalars[b]) {
        // An address is of one type, whatever its version: `IpAddr`, or `SocketAddr` with a port.
        (Scalar::Ipv4Addr(_) | Scalar::Ipv6Addr(_), Scalar::Ipv4Addr(_) | Scalar::Ipv6Addr(_)) => true,
        (Scalar::SocketAddrV4(_) | Scalar::SocketAddrV6(_), Scalar::SocketAddrV4(_) | Scalar::SocketAddrV6(_)) => true,
        (a, b) => discriminant(a) == discriminant(b),
    };
    for (low, lower) in scalars.iter().enumerate() {
        // Beside a `Null`, the first of them, a side left open goes through every type above.
        let above = (low..scalars.len()).filter(|&at| low == 0 || is_of_one_type(low, at));
        let above = above.collect::<Vec<_>>();
        assert_range((Included(lower), Unbounded), &above);
        assert_range((Excluded(lower), Unbounded), &above[1..]);

        let below = (0..=low).filter(|&at| is_of_one_type(low, at)).collect::<Vec<_>>();
        assert_range((Unbounded, Included(lower)), &below);
        assert_range((Unbounded, Excluded(lower)), &below[..below.len() - 1]);

        for (high, upper) in scalars.iter().enumerate() {
            if low == 0 || high == 0 || is_of_one_type(low, high) {
                let past = if low < high { low + 1..high } else { 0..0 };
                assert_range((Included(lower), Included(upper)), &(low..=high).collect::<Vec<_>>());
                assert_range((Included(lower), Excluded(upper)), &(low..high).collect::<Vec<_>>());
                assert_range(
                    (Excluded(lower), Included(upper)),
                    &(low + 1..=high).collect::<Vec<_>>(),
                );
                assert_range((Excluded(lower), Excluded(upper)), &past.collect::<Vec<_>>());

                continue;
            }

            // Each value of the one type stands before those of the other: no range goes from one to the other.
            for name in ["up", "down"] {
                assert_matches!(
                    r.query(name).range((Included(lower), Excluded(upper))).count(),
                    Err(AdbError::TypeMismatch { expected, found }) if expected != found
                );
            }
        }
    }
}

#[test]
fn a_limit_counts_the_entities_that_a_query_finds_and_no_other() {
    let n = Scalar::I64;

    for older in [false, true] {
        let (_dir, table) = indexed(&[index("by_age", "*/*", vec![asc("age")])], older);

        // The pattern selects two directories, which come before the values, since they have no age.
        store(
            &table,
            &[
                ("users/red/x", &[]),
                ("users/blue/x", &[]),
                ("users/ann", &[("age", 10)]),
                ("staff/bob", &[("age", 20)]),
                ("users/cid", &[("age", 30)]),
                ("staff/dan", &[("age", 40)]),
            ],
        );

        let r = table.read().unwrap();
        let query = || r.query("by_age");
        let all = ["users/ann", "staff/bob", "users/cid", "staff/dan"];
        for limit in 0..6 {
            assert_eq!(found(|| query().limit(limit)), all[..limit.min(4)]);

            let last = all.iter().rev().copied().take(limit).collect::<Vec<_>>();
            assert_eq!(found(|| query().reversed().limit(limit)), last);
        }

        // Those out of the scope of the query, or out of its range, do not count either.
        assert_eq!(found(|| query().under(path("staff")).limit(1)), ["staff/bob"]);
        assert_eq!(
            found(|| query().under(path("users")).limit(2)),
            ["users/ann", "users/cid"]
        );
        assert_eq!(
            found(|| r.rooted("users").unwrap().query("by_age").reversed().limit(1)),
            ["cid"]
        );
        assert_eq!(found(|| query().range(n(15)..).limit(2)), ["staff/bob", "users/cid"]);
        assert_eq!(found(|| query().range(..n(40)).reversed().limit(1)), ["users/cid"]);

        // The last one stands alone.
        assert_eq!(found(|| query().limit(1).limit(3)), all[..3]);

        // So it goes in a transaction, over the state that it leaves.
        let w = table.write().unwrap();
        w.rm("users/ann").unwrap();
        w.store("staff/eve", &fields(&[("age", 25)])).unwrap();
        assert_eq!(found(|| w.query("by_age").limit(2)), ["staff/bob", "staff/eve"]);
    }
}

#[test]
fn a_query_keeps_what_each_call_gives_it_whatever_their_order() {
    let (_dir, table) = indexed(&[index("by_day", "*/*", vec![asc("team"), asc("day")])], false);
    store(
        &table,
        &[
            ("users/a", &[("team", 1), ("day", 10)]),
            ("users/b", &[("team", 1), ("day", 20)]),
            ("users/c", &[("team", 1), ("day", 30)]),
            ("users/d", &[("team", 1), ("day", 40)]),
            ("staff/e", &[("team", 1), ("day", 35)]),
            ("users/f", &[("team", 0), ("day", 35)]),
        ],
    );

    // Without any of them, the query finds something else.
    type Call = fn(IndexQuery<'_>) -> IndexQuery<'_>;
    let mut calls: [Call; 5] = [
        |query| query.prefixed(&[Scalar::I64(1)]),
        |query| query.range(..Scalar::I64(40)),
        |query| query.reversed(),
        |query| query.limit(2),
        |query| query.under(path("users")),
    ];

    // Each of them comes before any other one, and after it, in one of these turns at least.
    let r = table.read().unwrap();
    for _ in 0..calls.len() {
        let query = || calls.iter().fold(r.query("by_day"), |query, call| call(query));
        assert_eq!(found(query), ["users/c", "users/b"]);

        calls.rotate_left(1);
    }

    for without in 0..calls.len() {
        let others = calls.iter().enumerate().filter(|(at, _)| *at != without);
        let query = || others.clone().fold(r.query("by_day"), |query, (_, call)| call(query));
        assert_ne!(found(query), ["users/c", "users/b"], "without the call {without}");
    }
}

#[test]
fn a_limit_counts_no_entity_that_is_gone_where_the_query_loads_what_it_finds() {
    const INDEX: TableDefinition<&[u8], &[u8]> = TableDefinition::new("$index");

    for older in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("db.redb");
        {
            let table = ArborDb::create(&file).unwrap().open_table("t").unwrap();
            table.create_index(&index("by_age", "*", vec![asc("age")])).unwrap();
            store(
                &table,
                &[
                    ("ann", &[("age", 10)]),
                    ("bob", &[("age", 20)]),
                    ("cid", &[("age", 30)]),
                    ("dan", &[("age", 40)]),
                ],
            );
        }

        if older {
            older_indexes::forget_names(&file, &[false]);
        }

        // The entry of `ann`, the first one, stays behind it, as ArborDb 1.0 could leave one.
        let (key, value) = {
            let db = Database::open(&file).unwrap();
            let index = db.begin_read().unwrap().open_table(INDEX).unwrap();
            let (key, value) = index.first().unwrap().unwrap();

            (key.value().to_vec(), value.value().to_vec())
        };
        {
            let table = ArborDb::open(&file).unwrap().open_table("t").unwrap();
            let w = table.write().unwrap();
            assert!(w.rm("ann").unwrap());
            w.commit().unwrap();
        }
        {
            let db = Database::open(&file).unwrap();
            let txn = db.begin_write().unwrap();
            txn.open_table(INDEX)
                .unwrap()
                .insert(key.as_slice(), value.as_slice())
                .unwrap();
            txn.commit().unwrap();
        }

        let table = ArborDb::open(&file).unwrap().open_table("t").unwrap();
        let r = table.read().unwrap();
        let first = || r.query("by_age").limit(2);
        assert_eq!(
            first().run::<Fields>().unwrap(),
            [fields(&[("age", 20)]), fields(&[("age", 30)])]
        );

        // The other ways to run a query take the word of the index, where its rows tell the paths.
        assert_eq!(first().count().unwrap(), 2);
        let ages = first()
            .run_keys()
            .unwrap()
            .into_iter()
            .map(|key| r.get(key, "age").unwrap());
        assert_eq!(ages.collect::<Vec<_>>(), [None, Some(Scalar::I64(20))]);
        assert_eq!(
            texts(first().run_paths().unwrap()),
            if older { ["bob", "cid"] } else { ["ann", "bob"] }
        );
    }
}

#[test]
fn a_directory_is_no_result_though_its_entry_orders_it_as_that_of_a_value_with_no_field() {
    for older in [false, true] {
        for unique in [false, true] {
            let def = IndexDef::new(
                String::from("by_age"),
                String::from("users/*"),
                vec![asc("age"), desc("rank")],
                unique,
            );
            let (_dir, table) = indexed(&[def], older);
            store(
                &table,
                &[
                    ("users/ann", &[]),
                    ("users/eve/profile", &[]),
                    ("users/bob", &[("rank", 2)]),
                ],
            );

            let nulls = [Scalar::Null, Scalar::Null];
            let w = table.write().unwrap();
            w.mkdir("users/team").unwrap();

            let query = || w.query("by_age").prefixed(&nulls);
            assert_eq!(texts(query().run_paths().unwrap()), ["users/ann"]);
            assert_eq!(query().run_keys().unwrap(), [w.key_of("users/ann").unwrap().unwrap()]);
            assert_eq!(
                told(&query().run_entries().unwrap()),
                [(path("users/ann"), nulls.to_vec())]
            );
            assert_eq!(query().count().unwrap(), 1);
            assert_eq!(query().run::<Fields>().unwrap(), [Fields::new()]);
            assert_eq!(w.query("by_age").count().unwrap(), 2);
        }
    }
}

/// Has the unique indexes of the database file at `path`, whose rows hold no name, key each entry by its columns alone,
/// as ArborDb 1.0 did: this release ends the key of one that holds a `Null` with its entity.
fn key_by_columns_alone(path: &Path) {
    const INDEX: TableDefinition<&[u8], &[u8]> = TableDefinition::new("$index");

    let db = Database::open(path).unwrap();
    let txn = db.begin_write().unwrap();
    {
        let mut index = txn.open_table(INDEX).unwrap();
        let rows = index
            .iter()
            .unwrap()
            .map(|row| {
                let (key, entity) = row.unwrap();

                (key.value().to_vec(), entity.value().to_vec())
            })
            .filter(|(key, entity)| key.ends_with(entity))
            .collect::<Vec<_>>();

        assert_eq!(rows.len(), 3, "the entries that hold a `Null`");

        for (key, entity) in rows {
            index.remove(key.as_slice()).unwrap();
            index
                .insert(&key[..key.len() - entity.len()], entity.as_slice())
                .unwrap();
        }
    }

    txn.commit().unwrap();
}

#[test]
fn a_query_finds_the_null_entries_that_an_earlier_release_keyed_by_their_columns_alone() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("db.redb");
    let columns = || vec![asc("age"), desc("rank")];
    let open = || ArborDb::open(&file).unwrap().open_table("t").unwrap();

    {
        let table = ArborDb::create(&file).unwrap().open_table("t").unwrap();
        for (name, pattern) in [("users", "users/*"), ("teams", "teams/*")] {
            let def = IndexDef::new(String::from(name), String::from(pattern), columns(), true);
            table.create_index(&def).unwrap();
        }

        store(
            &table,
            &[
                ("users/ann", &[("age", 40)]),
                ("users/bob", &[]),
                ("users/cid", &[("age", 40), ("rank", 1)]),
                ("teams/red/dan", &[]),
            ],
        );
    }

    older_indexes::forget_names(&file, &[true, true]);
    key_by_columns_alone(&file);

    // A `Null` stands first in ascending order, and last in descending order.
    let entries = [
        ("users/bob", [None, None]),
        ("users/cid", [Some(40), Some(1)]),
        ("users/ann", [Some(40), None]),
    ];
    let entries = entries.map(|(at, columns)| {
        let columns = columns.map(|n| n.map_or(Scalar::Null, Scalar::I64));

        (path(at), columns.to_vec())
    });
    let paths = entries.clone().map(|(path, _)| path);

    let assert_found = |table: &Table| {
        let r = table.read().unwrap();
        let query = || r.query("users");
        assert_eq!(told(&query().run_entries().unwrap()), entries);
        assert_eq!(query().run_paths().unwrap(), paths);
        assert_eq!(
            query().run_keys().unwrap(),
            paths.each_ref().map(|path| r.key_of(path).unwrap().unwrap())
        );
        assert_eq!(query().run::<Fields>().unwrap().len(), 3);
        assert_eq!(query().count().unwrap(), 3);
        assert_eq!(query().prefixed(&[Scalar::Null]).run_paths().unwrap(), paths[..1]);
        assert_eq!(query().range(..=Scalar::Null).run_paths().unwrap(), paths[..1]);
        assert_eq!(query().range(Scalar::I64(0)..).run_paths().unwrap(), paths[1..]);

        // The one entity of the other index is a directory.
        assert_eq!(r.query("teams").count().unwrap(), 0);
        assert!(r.query("teams").run_keys().unwrap().is_empty());
        assert!(r.query("teams").run_paths().unwrap().is_empty());
        assert!(r.query("teams").run_entries().unwrap().is_empty());
    };

    let table = open();
    assert_found(&table);

    // So it does once a repair has given each entry the key and the names of this release.
    for name in ["users", "teams"] {
        assert!(table.repair_index(name).unwrap().is_sound());
    }

    assert_found(&table);
}

#[test]
fn a_view_tells_paths_below_its_root_and_keeps_every_scope_there() {
    for older in [false, true] {
        let def = index("by_age", "*/*/*", vec![asc("age")]);
        let (_dir, table) = indexed(&[def], older);
        store(
            &table,
            &[
                ("a/a/a", &[("age", 1)]),
                ("a/a/b", &[("age", 2)]),
                ("a/b/a", &[("age", 3)]),
                ("b/a/a", &[("age", 4)]),
            ],
        );

        // The root of a view, the scopes given to a query in turn, then the paths that it finds.
        let cases: [(&str, &[&str], &[&str]); 11] = [
            ("", &[], &["a/a/a", "a/a/b", "a/b/a", "b/a/a"]),
            ("", &["a/a"], &["a/a/a", "a/a/b"]),
            ("a", &[], &["a/a", "a/b", "b/a"]),
            // A scope is relative to the root of the view, as any path given to it is,
            ("a", &["a"], &["a/a", "a/b"]),
            ("a", &["a/a"], &["a/a"]),
            // so that none leads out of it.
            ("a", &["b/a"], &["b/a"]),
            ("b", &["b"], &[]),
            // The last one stands alone.
            ("a", &["a/a", "b"], &["b/a"]),
            ("a", &["b", ""], &["a/a", "a/b", "b/a"]),
            // An entity may stand at the root of the view, or above it.
            ("a/a/b", &[], &[""]),
            ("a/a/b/c", &[], &[]),
        ];

        let ages = |values: Vec<Fields>| values.iter().map(|value| value["age"]).collect::<Vec<_>>();
        macro_rules! assert_scoped {
            ($txn:ident) => {
                for (root, scopes, expected) in cases {
                    let what = format!("{scopes:?} in '{root}'");
                    let view = $txn.rooted(root).unwrap();
                    let query = || {
                        scopes
                            .iter()
                            .fold(view.query("by_age"), |query, scope| query.under(path(scope)))
                    };

                    let paths = query().run_paths().unwrap();
                    let keys = query().run_keys().unwrap();
                    let entries = query().run_entries().unwrap();
                    assert_eq!(texts(paths.clone()), expected, "{what}");
                    assert_eq!(query().count().unwrap(), expected.len(), "{what}");
                    assert!(entries.iter().map(FoundEntry::path).eq(&paths), "{what}");
                    assert!(entries.iter().map(FoundEntry::key).eq(keys.clone()), "{what}");

                    // The transaction reads the same value by each key as the view does by its path.
                    for (key, path) in zip(keys, &paths) {
                        assert_eq!(
                            $txn.load::<Fields>(key).unwrap(),
                            view.load(path).unwrap(),
                            "{what}"
                        );
                    }

                    // The view reads each value at the path that it tells, and finds the same ones as `run`.
                    let read = paths
                        .iter()
                        .map(|path| view.load(path).unwrap().unwrap())
                        .collect();
                    assert_eq!(ages(query().run().unwrap()), ages(read), "{what}");
                }

                // A view in a view is one at the path that both make.
                let nested = $txn.rooted("a").unwrap().rooted("a").unwrap();
                assert_eq!(texts(nested.query("by_age").run_paths().unwrap()), ["a", "b"]);
                assert_eq!(ages(nested.find("by_age", &numbers(&[2])).unwrap()), [2]);
            };
        }

        let r = table.read().unwrap();
        assert_scoped!(r);

        let w = table.write().unwrap();
        assert_scoped!(w);
    }
}

#[test]
fn a_path_holds_each_name_whole_whatever_its_text_reads_back_as() {
    let names = [
        "a/b",
        "",
        "[0]",
        "*",
        "é, ñ",
        "a name longer than what a path holds in place",
    ];

    for older in [false, true] {
        let def = index("by_age", "*/*", vec![asc("age")]);
        let (_dir, table) = indexed(&[def], older);

        let paths = names.map(|name| APath::root().child_name(name).child_name(name));
        let w = table.write().unwrap();
        for (age, path) in zip(0.., &paths) {
            w.store(path, &fields(&[("age", age)])).unwrap();
        }
        w.commit().unwrap();

        let r = table.read().unwrap();
        assert_eq!(r.query("by_age").run_paths().unwrap(), paths);
        for (age, path) in zip(0.., &paths) {
            let under = path.parent().unwrap();
            assert_eq!(
                r.query("by_age").under(under).run_paths().unwrap(),
                std::slice::from_ref(path)
            );

            let view = r.rooted(path).unwrap();
            assert_eq!(view.query("by_age").run_paths().unwrap(), [APath::root()]);
            assert_eq!(view.load::<Fields>("").unwrap(), Some(fields(&[("age", age)])));
        }
    }
}

#[test]
fn each_way_refuses_an_index_that_is_not_there_and_what_its_columns_cannot_answer() {
    let (_dir, table) = users(false);
    let r = table.read().unwrap();

    /// A way to run a query, whatever it finds.
    type Way = fn(IndexQuery<'_>) -> AdbResult<()>;

    /// Each of them, beside its name.
    const WAYS: [(&str, Way); 5] = [
        ("run", |query| query.run::<Fields>().map(drop)),
        ("run_keys", |query| query.run_keys().map(drop)),
        ("run_paths", |query| query.run_paths().map(drop)),
        ("run_entries", |query| query.run_entries().map(drop)),
        ("count", |query| query.count().map(|_| ())),
    ];

    for (way, run) in WAYS {
        // Even one that is to find nothing.
        for query in [r.query("by_name"), r.query("by_name").limit(0)] {
            assert_matches!(
                run(query),
                Err(AdbError::IndexNotFound { index }) if index == "by_name",
                "{way}"
            );
        }

        // A range bounds one more column.
        let by_age = |values| r.query("by_age").prefixed(&numbers(values));
        for query in [
            by_age(&[1, 2, 3]),
            by_age(&[1, 2, 3]).limit(0),
            by_age(&[1, 2]).range(Scalar::I64(3)..),
            by_age(&[1, 2]).range(..Scalar::I64(3)),
        ] {
            assert_matches!(
                run(query),
                Err(AdbError::IndexArity { index, expected: 2, got: 3 }) if index == "by_age",
                "{way}"
            );
        }

        assert_matches!(run(by_age(&[1, 2]).range(..)), Ok(()), "{way}");

        assert_matches!(
            run(by_age(&[]).range(Scalar::I32(1)..Scalar::I64(2))),
            Err(AdbError::TypeMismatch {
                expected: "i32",
                found:    "i64",
            }),
            "{way}"
        );
    }
}

#[test]
fn an_index_over_a_table_never_written_finds_nothing() {
    for older in [false, true] {
        let (_dir, table) = indexed(&[index("by_age", "users/*", vec![asc("age")])], older);

        let r = table.read().unwrap();
        assert!(r.query("by_age").run_keys().unwrap().is_empty());
        assert!(r.query("by_age").run_paths().unwrap().is_empty());
        assert!(r.query("by_age").run_entries().unwrap().is_empty());
        assert_eq!(r.query("by_age").count().unwrap(), 0);

        let w = table.write().unwrap();
        assert!(w.query("by_age").run_paths().unwrap().is_empty());
        assert_eq!(w.query("by_age").count().unwrap(), 0);
    }
}

#[test]
fn an_entry_holds_what_its_columns_read_whatever_the_type_of_a_scalar() {
    let scalars = scalars();
    let columns = [("up", asc("x")), ("down", desc("x"))];
    let defs = columns.map(|(name, column)| index(name, "*", vec![column]));

    for older in [false, true] {
        let (_dir, table) = indexed(&defs, older);

        let w = table.write().unwrap();
        for (at, scalar) in scalars.iter().enumerate() {
            let value = Value::Node(BTreeMap::from([(String::from("x"), Value::Leaf(scalar.clone()))]));
            w.store_value(format!("v{at}"), &value).unwrap();
        }
        w.commit().unwrap();

        let r = table.read().unwrap();
        for def in &defs {
            let entries = r.query(def.name()).run_entries().unwrap();
            assert_eq!(entries.len(), scalars.len());

            for entry in entries {
                let x = r.get(entry.path(), "x").unwrap().unwrap();

                assert_eq!(entry.columns(), [x], "{}", def.name());
            }

            // Its scalar finds it again, alone.
            for (at, scalar) in scalars.iter().enumerate() {
                let found = r.query(def.name()).prefixed(std::slice::from_ref(scalar)).run_entries();
                let expected = (path(&format!("v{at}")), vec![scalar.clone()]);

                assert_eq!(told(&found.unwrap()), [expected], "{}", def.name());
            }
        }
    }
}

/// The scalars of [`scalars`], in the order of an index, with the ends of the types that have several forms.
fn extremes() -> Vec<Scalar> {
    let mut extremes = Vec::new();
    for scalar in scalars() {
        match scalar {
            Scalar::F64(infinity) => {
                extremes.extend([-f64::NAN, -infinity, -0.0, 0.0, infinity, f64::NAN].map(Scalar::F64));
            }
            Scalar::I64(_) => extremes.extend([i64::MIN, -1, 0, i64::MAX].map(Scalar::I64)),
            Scalar::U8(_) => extremes.extend([0, 1, 0xFE, 0xFF].map(Scalar::U8)),
            #[cfg(feature = "bigfloat-as-scalar")]
            Scalar::BigFloat(number) => {
                use num_bigfloat::{INF_NEG, INF_POS, NAN, ZERO};

                extremes.extend([INF_NEG, number, ZERO, number.abs(), INF_POS, NAN].map(Scalar::BigFloat));
            }
            other => extremes.push(other),
        }
    }

    extremes
}

/// A scalar of each type, in the order of an index.
fn scalars() -> Vec<Scalar> {
    use jiff::{
        civil::{date, time},
        SignedDuration,
        Timestamp,
    };

    vec![
        Scalar::Null,
        Scalar::Bool(true),
        Scalar::I8(-1),
        Scalar::I16(-300),
        Scalar::I32(70_000),
        Scalar::I64(i64::MIN),
        Scalar::I128(i128::MAX),
        Scalar::U8(200),
        Scalar::U16(60_000),
        Scalar::U32(u32::MAX),
        Scalar::U64(u64::MAX),
        Scalar::U128(u128::MAX),
        Scalar::F32(-1.5),
        Scalar::F64(f64::INFINITY),
        Scalar::Str(String::new()),
        Scalar::Str(String::from("a\0b, é")),
        Scalar::Bytes(vec![0x00, 0xFF, 0x00, 0x01]),
        Scalar::Uuid(uuid::Uuid::from_u128(12)),
        Scalar::Date(date(2026, 12, 27)),
        Scalar::Time(time(23, 59, 59, 250_000_000)),
        Scalar::DateTime(Timestamp::constant(1_798_329_600, 5)),
        Scalar::Duration(SignedDuration::from_millis(-90_500)),
        #[cfg(feature = "bigint-as-scalar")]
        Scalar::BigInt(num_bigint::BigInt::from(u128::MAX) * -3),
        #[cfg(feature = "bigfloat-as-scalar")]
        Scalar::BigFloat("-12.5e40".parse().unwrap()),
        #[cfg(feature = "rational-as-scalar")]
        Scalar::Rational(arbordb::data::rational::BigRational::new(
            num_bigint::BigInt::from(-355),
            num_bigint::BigInt::from(113),
        )),
        Scalar::FKey("fkey:users:00000000-0000-0000-0000-00000000000c".parse().unwrap()),
        Scalar::StdDuration(Duration::from_millis(90_500)),
        Scalar::SystemTime(i128::MIN),
        Scalar::Ipv4Addr(Ipv4Addr::LOCALHOST),
        Scalar::Ipv6Addr(Ipv6Addr::LOCALHOST),
        Scalar::SocketAddrV4(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 80)),
        Scalar::SocketAddrV6(Box::new(SocketAddrV6::new(Ipv6Addr::LOCALHOST, 80, 7, 3))),
    ]
}
