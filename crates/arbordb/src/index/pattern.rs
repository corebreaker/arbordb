//! Index scope patterns: which entities an index covers, and which a write touched.
//!
//! A pattern is a slash-separated access path in which a `*` segment is a wildcard
//! matching any single child (`users/*` selects every direct child of `users`);
//! every other segment matches literally. It is not recursive — `*` spans exactly
//! one level — and the empty pattern matches the table root (one entity).
//!
//! A table registers no index whose pattern can select no value
//! (see [`IndexDef::validate`](super::IndexDef::validate)):
//! the empty one, since no value is ever stored at the root,
//! or one with a segment `.` or `..`, which names no a-node ([`Pattern::step`]).
//! [`Pattern::parse`] takes both all the same: an earlier release may have registered an index with one,
//! and every mutation parses the pattern of each index of its table,
//! so that a refusal there would fail every write on that table.
//!
//! Given the access path a mutation touched, [`Pattern::affected_entities`]
//! returns exactly the matching entities on that path's root-to-a-node line — the
//! only ones whose indexed columns the mutation could have changed. The walk is
//! pruned to that line, so it visits only nodes the mutation could affect.
//!
//! Each comes with the [`Names`] that its wildcards take on the way there, which the row of the entity holds,
//! and from which the pattern makes the path of the entity again ([`Pattern::path`]).
//! A query on an index whose rows hold none finds them by the same walk, for the entities that it matches alone
//! ([`Pattern::names_of`]).

use super::names::{next_name, Names};
use crate::{
    codec::ArchivedDir,
    engine::{child_of, entry_split, EntryBytes, EntryKind, Reached},
    error::{AdbError, AdbResult},
    path::APath,
    AKey,
};

use redb::ReadableTable;
use std::collections::{HashMap, HashSet};

/// A parsed index scope pattern.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Pattern {
    /// The parsed segments, in path order.
    segs: Vec<PatternSeg>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum PatternSeg {
    /// A fixed name that must match exactly.
    Lit(String),
    /// `*`: matches any single child.
    Star,
}

impl Pattern {
    /// Parses a pattern such as `users/*` or `org/teams/*`. The empty string is the
    /// root pattern. An empty segment is refused, wherever it stands:
    /// [`IndexDef::new`](super::IndexDef::new) has left out the `/` that a pattern may start with.
    pub(crate) fn parse(pattern: &str) -> AdbResult<Pattern> {
        let mut segs = Vec::new();
        if pattern.is_empty() {
            return Ok(Pattern {
                segs,
            });
        }

        for token in pattern.split('/') {
            if token.is_empty() {
                return Err(AdbError::InvalidPath(format!(
                    "empty segment in index pattern '{pattern}'"
                )));
            }

            if token == "*" {
                segs.push(PatternSeg::Star);
            } else {
                segs.push(PatternSeg::Lit(token.to_string()));
            }
        }

        Ok(Pattern {
            segs,
        })
    }

    /// The depth (number of access-path levels) at which this pattern's entities sit.
    pub(crate) fn depth(&self) -> usize {
        self.segs.len()
    }

    /// The first segment of this pattern that an access path takes for a step, if any:
    /// `.`, to the a-node itself, or `..`, to its parent.
    /// No a-node takes such a name, so that the pattern selects none.
    /// Any other segment may be a name, `t[0]` included, which the text of a path cannot carry,
    /// but which [`APath::child_name`] takes as it comes.
    pub(crate) fn step(&self) -> Option<&str> {
        self.segs.iter().find_map(|seg| match seg {
            PatternSeg::Lit(name) if is_step(name) => Some(name.as_str()),
            _ => None,
        })
    }

    /// Whether an entity this pattern matches may lie on the root-to-a-node line of `scope`,
    /// as [`affected_entities`](Self::affected_entities) finds them: each name the scope descends through,
    /// as deep as the pattern goes, is the one its segment names, or one a wildcard matches.
    /// When none may, a mutation at `scope` gives no entity of the pattern an entry, and takes none out.
    pub(crate) fn reaches(&self, scope: &APath) -> bool {
        self.segs.iter().zip(scope.names()).all(|(seg, name)| match seg {
            PatternSeg::Lit(lit) => lit == name.as_str(),
            PatternSeg::Star => true,
        })
    }

    /// The names that the wildcards of this pattern take down to `scope`, which begin those of each entity
    /// that it matches at `scope` or below it. `None` where no entity of the pattern may stand there.
    pub(crate) fn names_within(&self, scope: &APath) -> Option<Names> {
        if self.depth() < scope.len() || !self.reaches(scope) {
            return None;
        }

        let mut names = Names::default();
        for (seg, name) in self.segs.iter().zip(scope.names()) {
            if matches!(seg, PatternSeg::Star) {
                names.push(name);
            }
        }

        Some(names)
    }

    /// The access path of the entity to which `names` lead, one for each wildcard of this pattern, in order.
    /// It fails with [`Corrupt`](AdbError::Corrupt) where they are not as many,
    /// or where the path would hold a step for a name, which leads elsewhere: no a-node of a sound table takes one.
    pub(crate) fn path(&self, mut names: &[u8]) -> AdbResult<APath> {
        let mut path = APath::root();

        for seg in &self.segs {
            let name = match seg {
                PatternSeg::Lit(name) => name.as_str(),
                PatternSeg::Star => next_name(&mut names)?,
            };

            if is_step(name) {
                return Err(AdbError::Corrupt(format!("'{name}' is no name of an a-node")));
            }

            path.push_name(name);
        }

        if !names.is_empty() {
            return Err(AdbError::Corrupt(
                "an index row holds more names than its pattern takes".into(),
            ));
        }

        Ok(path)
    }

    /// The entities this pattern matches that lie on the same root-to-a-node line as `scope`
    /// (the path a mutation touched), in the order of their paths, each with the names that lead to it.
    pub(crate) fn affected_entities<R>(&self, data: &R, scope: &APath) -> AdbResult<Vec<(Names, AKey)>>
    where
        R: ReadableTable<u128, EntryBytes>, {
        self.walk(data, scope, None)
    }

    /// The names that lead to each entity of `wanted` that this pattern matches
    /// on the root-to-a-node line of `scope`: the walk ends once it has found them all.
    /// Where several names of a corrupted table lead to one of them, it comes with the first ones.
    pub(crate) fn names_of<R>(
        &self,
        data: &R,
        scope: &APath,
        wanted: HashSet<AKey>,
    ) -> AdbResult<HashMap<AKey, Names>>
    where
        R: ReadableTable<u128, EntryBytes>, {
        if wanted.is_empty() {
            return Ok(HashMap::new());
        }

        let entities = self.walk(data, scope, Some(wanted))?;

        Ok(entities.into_iter().map(|(names, entity)| (entity, names)).collect())
    }

    /// The entities this pattern matches that lie on the root-to-a-node line of `scope`, in the order of their paths,
    /// each with the names that lead to it. Where `wanted` tells some, it takes these alone, each of them once,
    /// and ends with the last one.
    fn walk<R>(&self, data: &R, scope: &APath, mut wanted: Option<HashSet<AKey>>) -> AdbResult<Vec<(Names, AKey)>>
    where
        R: ReadableTable<u128, EntryBytes>, {
        let scope = scope.names();

        let mut entities = Vec::new();
        let mut reached = Reached::default();

        // The a-nodes left to visit, each with the number of segments that lead to it: no call for each step down,
        // since nothing limits how deep a pattern goes, nor how deep directories are nested.
        let mut left = vec![(Names::default(), AKey::ROOT, 0)];
        while let Some((names, akey, depth)) = left.pop() {
            // Every pattern segment consumed: `akey` is a matched entity.
            let Some(seg) = self.segs.get(depth) else {
                if wanted.as_mut().is_none_or(|wanted| wanted.remove(&akey)) {
                    entities.push((names, akey));
                }

                if wanted.as_ref().is_some_and(HashSet::is_empty) {
                    break;
                }

                continue;
            };

            let (name, names) = match (seg, scope.get(depth)) {
                // Within `scope`, this segment must equal the path the mutation
                // took; otherwise the entity is on a different branch.
                (PatternSeg::Lit(name), Some(taken)) if taken.as_str() != name => continue,
                (PatternSeg::Lit(name), _) => (name.as_str(), names),
                // The wildcard binds to the one child the mutation descended into.
                (PatternSeg::Star, Some(taken)) => (taken.as_str(), names.then(taken)),
                // Past the mutation's path: it sits above these entities, so
                // every child is in scope, the first one next.
                (PatternSeg::Star, None) => {
                    // The children that this last segment matches are entities: it leaves those that no one wants.
                    let entities = wanted.as_ref().filter(|_| depth + 1 == self.depth());
                    let takes = |child| entities.is_none_or(|entities| entities.contains(&child));

                    let children = Self::children(data, akey, &names, &mut reached, takes)?;
                    left.extend(children.into_iter().rev().map(|(names, akey)| (names, akey, depth + 1)));

                    continue;
                }
            };

            left.extend(child_of(data, akey, name)?.map(|akey| (names, akey, depth + 1)));
        }

        Ok(entities)
    }

    /// The children of directory `akey` that `takes` takes, each with the names that lead to it:
    /// those of the directory, `names`, then its own. None if the directory is absent, or is not one.
    ///
    /// It notes in `reached` that the walk goes down the directory, which it does once.
    /// A walk that follows one name at each step needs no such note, and ends with the pattern.
    /// One that takes every child does: where several names lead to one directory,
    /// the a-nodes left to visit would multiply at each wildcard.
    fn children<R>(
        data: &R,
        akey: AKey,
        names: &Names,
        reached: &mut Reached,
        takes: impl Fn(AKey) -> bool,
    ) -> AdbResult<Vec<(Names, AKey)>>
    where
        R: ReadableTable<u128, EntryBytes>, {
        // Borrowed in place: only the names of the children that it takes are copied.
        let Some(entry) = data.get(u128::from(akey))? else {
            return Ok(Vec::new());
        };

        let (kind, payload) = entry_split(entry.value())?;
        if kind != EntryKind::Dir {
            return Ok(Vec::new());
        }

        let dir = ArchivedDir::new(payload)?;
        if dir.len() > 0 {
            reached.enter(akey)?;
        }

        dir.entries_of(takes)
            .map(|entry| entry.map(|(name, child)| (names.then(name), child)))
            .collect()
    }
}

/// Whether an access path takes `name` for a step, to the a-node itself or to its parent, and so holds it as no name.
fn is_step(name: &str) -> bool {
    matches!(name, "." | "..")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        codec::{encode, encode_dir, Depth},
        data::Scalar,
        engine::{data_def, dir_entry, file_entry},
        value::Value,
    };

    use redb::{Database, backends::InMemoryBackend};
    use smol_str::SmolStr;
    use std::{assert_matches, collections::BTreeMap};

    fn lit(name: &str) -> PatternSeg {
        PatternSeg::Lit(name.to_string())
    }

    /// The access path `path` names, the root for the empty string.
    fn path(path: &str) -> APath {
        if path.is_empty() {
            return APath::root();
        }

        APath::parse(path).unwrap()
    }

    #[test]
    fn a_pattern_reaches_the_scopes_on_the_lines_of_its_entities() {
        let pattern = Pattern::parse("users/*/profile").unwrap();

        // Above its entities, at them and below them, through any name its wildcard matches.
        for scope in [
            "",
            "users",
            "users/bob",
            "users/bob/profile",
            "users/bob/profile/avatar",
        ] {
            assert!(pattern.reaches(&path(scope)), "'{scope}'");
        }

        // Off their lines, through a name other than one of its literal segments.
        for scope in [
            "staff",
            "staff/bob/profile",
            "users/bob/settings",
            "users/bob/settings/theme",
        ] {
            assert!(!pattern.reaches(&path(scope)), "'{scope}'");
        }

        // The root pattern, whose one entity is the root, reaches every scope.
        assert!(Pattern::parse("").unwrap().reaches(&path("staff/bob")));
    }

    /// Hands `test` a table that holds three files: `users/alice`, `users/bob` and `staff/carol`.
    fn with_files(test: impl FnOnce(&redb::Table<'_, u128, EntryBytes>)) {
        let db = Database::builder().create_with_backend(InMemoryBackend::new()).unwrap();
        let txn = db.begin_write().unwrap();
        let mut data = txn.open_table(data_def("t")).unwrap();

        let [alice, bob, carol, users, staff] = [(); 5].map(|()| AKey::generate());
        let file = file_entry(None, &encode(&Value::Leaf(Scalar::Null), Depth::default()).unwrap());
        for akey in [alice, bob, carol] {
            data.insert(u128::from(akey), file.as_slice()).unwrap();
        }

        let dirs = [
            (users, vec![("alice", alice), ("bob", bob)]),
            (staff, vec![("carol", carol)]),
            (AKey::ROOT, vec![("staff", staff), ("users", users)]),
        ];

        for (akey, children) in dirs {
            let children: BTreeMap<SmolStr, AKey> = children
                .into_iter()
                .map(|(name, child)| (SmolStr::from(name), child))
                .collect();

            data.insert(u128::from(akey), dir_entry(None, &encode_dir(&children)).as_slice())
                .unwrap();
        }

        test(&data);
    }

    #[test]
    fn the_names_that_lead_to_a_scope_begin_those_of_the_entities_there_alone() {
        let patterns = ["", "*", "users/*", "users/bob", "*/carol", "*/*"];
        let scopes = ["", "users", "users/bob", "users/bo", "users/bob/x", "staff", "teams"];

        with_files(|data| {
            for pattern in patterns {
                let parsed = Pattern::parse(pattern).unwrap();
                let entities = parsed.affected_entities(data, &APath::root()).unwrap();

                for scope in scopes.map(path) {
                    let within = parsed.names_within(&scope);

                    for (names, _) in &entities {
                        let at = parsed.path(names.as_bytes()).unwrap();
                        let is_within = within
                            .as_ref()
                            .is_some_and(|within| names.as_bytes().starts_with(within.as_bytes()));

                        assert_eq!(
                            is_within,
                            at.names().starts_with(scope.names()),
                            "'{at}' of '{pattern}' within '{scope}'"
                        );
                    }
                }
            }
        });
    }

    #[test]
    fn a_path_takes_one_name_for_each_wildcard_and_no_step_for_one() {
        let pattern = Pattern::parse("users/*/pets/*").unwrap();
        let names = |names: &[&str]| names.iter().fold(Names::default(), |all, name| all.then(name));

        let at = pattern.path(names(&["ann", "rex"]).as_bytes()).unwrap();
        assert_eq!(at, path("users/ann/pets/rex"));

        // A name may hold what separates two of them in the text of a path, as `child_name` lets one.
        let at = pattern.path(names(&["a/b", ""]).as_bytes()).unwrap();
        assert_eq!(at.names(), ["users", "a/b", "pets", ""]);

        for corrupted in [&[][..], &["ann"], &["ann", "rex", "tom"], &[".", "rex"], &["ann", ".."]] {
            let at = pattern.path(names(corrupted).as_bytes());

            assert_matches!(at, Err(AdbError::Corrupt(_)), "{corrupted:?}");
        }

        // An earlier release may have registered a pattern with a step, whose wildcards lead to no a-node.
        assert_matches!(Pattern::parse("users/..").unwrap().path(&[]), Err(AdbError::Corrupt(_)));
    }

    #[test]
    fn the_names_of_the_entities_wanted_are_those_that_lead_to_them() {
        with_files(|data| {
            for pattern in ["*", "users/*", "users/bob", "*/carol", "*/*"] {
                let parsed = Pattern::parse(pattern).unwrap();
                let entities = parsed.affected_entities(data, &APath::root()).unwrap();

                // An a-node that the pattern does not match has no names.
                let other = AKey::generate();

                for (names, entity) in &entities {
                    let found = parsed.names_of(data, &APath::root(), HashSet::from([*entity, other]));

                    assert_eq!(found.unwrap(), HashMap::from([(*entity, names.clone())]), "'{pattern}'");
                }

                // Nor has one out of the scope.
                let wanted = || entities.iter().map(|(_, entity)| *entity).collect::<HashSet<_>>();
                let under = |scope: &str| parsed.names_of(data, &path(scope), wanted()).unwrap().len();
                let below = |scope: &str| parsed.affected_entities(data, &path(scope)).unwrap().len();

                assert_eq!(under(""), entities.len(), "'{pattern}'");
                for scope in ["users", "users/bob", "staff", "teams"] {
                    assert_eq!(under(scope), below(scope), "'{pattern}' under '{scope}'");
                }

                assert!(
                    parsed
                        .names_of(data, &APath::root(), HashSet::new())
                        .unwrap()
                        .is_empty()
                );
            }
        });
    }

    #[test]
    fn the_search_of_an_entity_reads_the_names_of_no_other_and_ends_with_it() {
        let db = Database::builder().create_with_backend(InMemoryBackend::new()).unwrap();
        let txn = db.begin_write().unwrap();
        let mut data = txn.open_table(data_def("t")).unwrap();

        // `ann` twice, then a name that is no text: the last byte of the directory is that of `z`.
        let [ann, zoe] = [(); 2].map(|()| AKey::generate());
        let root = BTreeMap::from([
            (SmolStr::from("ann"), ann),
            (SmolStr::from("twin"), ann),
            (SmolStr::from("z"), zoe),
        ]);

        let mut entry = dir_entry(None, &encode_dir(&root));
        *entry.last_mut().unwrap() = 0xFF;
        data.insert(u128::from(AKey::ROOT), entry.as_slice()).unwrap();

        let pattern = Pattern::parse("*").unwrap();
        let names_of = |entity| pattern.names_of(&data, &APath::root(), HashSet::from([entity]));

        // Of the two names of a corrupted table that lead to it, the first one is told.
        assert_eq!(
            names_of(ann).unwrap(),
            HashMap::from([(ann, Names::default().then("ann"))])
        );
        assert_matches!(names_of(zoe), Err(AdbError::Corrupt(_)));
        assert_matches!(
            pattern.affected_entities(&data, &APath::root()),
            Err(AdbError::Corrupt(_))
        );

        // `a` and `b`, two directories: the second one, of which nothing can be read, comes once `ann` is found.
        let [a, b] = [(); 2].map(|()| AKey::generate());
        let dirs = [
            (AKey::ROOT, vec![("a", a), ("b", b)]),
            (a, vec![("ann", ann), ("zoe", zoe)]),
        ];

        for (akey, children) in dirs {
            let children = children
                .into_iter()
                .map(|(name, child)| (SmolStr::from(name), child))
                .collect();

            data.insert(u128::from(akey), dir_entry(None, &encode_dir(&children)).as_slice())
                .unwrap();
        }

        data.insert(u128::from(b), dir_entry(None, &[]).as_slice()).unwrap();

        let pattern = Pattern::parse("*/*").unwrap();
        let names_of = |entities: &[AKey]| {
            let wanted = entities.iter().copied().collect();

            pattern.names_of(&data, &APath::root(), wanted).map(|names| names.len())
        };
        assert_eq!(names_of(&[ann]).unwrap(), 1);
        assert_eq!(names_of(&[ann, zoe]).unwrap(), 2);
        assert_matches!(names_of(&[ann, AKey::generate()]), Err(AdbError::Corrupt(_)));
    }

    #[test]
    fn a_pattern_finds_entities_only_on_the_lines_of_the_scopes_it_reaches() {
        let scopes = [
            "",
            "users",
            "users/bob",
            "users/bob/x",
            "users/dan",
            "staff",
            "staff/carol",
            "teams",
        ];

        with_files(|data| {
            let mut found = 0;

            for pattern in ["", "*", "users/*", "users/bob", "*/carol", "staff/*/x"] {
                let parsed = Pattern::parse(pattern).unwrap();

                for scope in scopes {
                    let entities = parsed.affected_entities(data, &path(scope)).unwrap();
                    assert!(
                        entities.is_empty() || parsed.reaches(&path(scope)),
                        "'{pattern}' finds entities on the line of '{scope}', which it does not reach"
                    );

                    found += entities.len();
                }
            }

            // Entities were found, on the lines of the scopes reached.
            assert!(found > 0);
        });
    }

    #[test]
    fn every_entity_of_a_pattern_comes_with_the_names_that_lead_to_it() {
        let cases: [(&str, &[&str]); 8] = [
            ("", &[""]),
            ("*", &["staff", "users"]),
            ("users/*", &["users/alice", "users/bob"]),
            ("users/bob", &["users/bob"]),
            ("*/*", &["staff/carol", "users/alice", "users/bob"]),
            ("*/carol", &["staff/carol"]),
            ("users/dan", &[]),
            ("*/*/*", &[]),
        ];

        with_files(|data| {
            for (pattern, paths) in cases {
                let parsed = Pattern::parse(pattern).unwrap();
                let found = parsed.affected_entities(data, &APath::root()).unwrap();
                assert_eq!(found.len(), paths.len(), "'{pattern}'");

                for ((names, entity), at) in found.iter().zip(paths) {
                    assert_eq!(parsed.path(names.as_bytes()).unwrap(), path(at), "'{pattern}'");

                    // The path leads to the entity, by the names alone.
                    let reached = path(at)
                        .names()
                        .iter()
                        .try_fold(AKey::ROOT, |akey, name| child_of(data, akey, name).unwrap());
                    assert_eq!(reached, Some(*entity), "'{at}'");
                }
            }
        });
    }

    #[test]
    fn a_wildcard_fails_in_a_directory_that_it_cannot_read_or_goes_down_already() {
        let db = Database::builder().create_with_backend(InMemoryBackend::new()).unwrap();
        let txn = db.begin_write().unwrap();
        let mut data = txn.open_table(data_def("t")).unwrap();

        let entities = |data: &redb::Table<'_, u128, EntryBytes>| {
            Pattern::parse("*/*/*").unwrap().affected_entities(data, &APath::root())
        };

        // The root in itself, at two names: each of them leads down it again.
        let root = BTreeMap::from([(SmolStr::from("a"), AKey::ROOT), (SmolStr::from("b"), AKey::ROOT)]);
        let mut entry = dir_entry(None, &encode_dir(&root));
        data.insert(u128::from(AKey::ROOT), entry.as_slice()).unwrap();
        assert_matches!(entities(&data), Err(AdbError::Corrupt(_)));

        // The last byte is that of the name `b`.
        *entry.last_mut().unwrap() = 0xFF;
        data.insert(u128::from(AKey::ROOT), entry.as_slice()).unwrap();
        assert_matches!(entities(&data), Err(AdbError::Corrupt(_)));
    }

    #[test]
    fn parses_a_wildcard_pattern() {
        assert_eq!(
            Pattern::parse("users/*").unwrap().segs,
            vec![lit("users"), PatternSeg::Star]
        );
    }

    #[test]
    fn the_empty_pattern_matches_the_root() {
        assert!(Pattern::parse("").unwrap().segs.is_empty());
    }

    #[test]
    fn a_segment_is_a_step_where_an_access_path_holds_it_as_no_name() {
        // The first one is reported, wherever it stands.
        for (pattern, step) in [
            (".", "."),
            ("..", ".."),
            ("./users", "."),
            ("users/../staff/*", ".."),
            ("*/.", "."),
            ("users/*/../.", ".."),
        ] {
            let parsed = Pattern::parse(pattern).unwrap();

            assert_eq!(parsed.step(), Some(step), "'{pattern}'");
            assert!(APath::root().child_name(step).is_root(), "'{step}'");
        }

        // Any other segment may be a name, though it holds a dot or a bracket, or looks like a wildcard.
        for pattern in [
            "", "*", "users/*", ".hidden", "...", "a.b", "t[0]", "t]", "a*", "**", " ",
        ] {
            let parsed = Pattern::parse(pattern).unwrap();
            assert_eq!(parsed.step(), None, "'{pattern}'");

            for seg in &parsed.segs {
                if let PatternSeg::Lit(name) = seg {
                    assert_eq!(APath::root().child_name(name).last(), Some(name.as_str()));
                }
            }
        }
    }

    #[test]
    fn rejects_empty_segments() {
        assert!(Pattern::parse("users//*").is_err());
        assert!(Pattern::parse("/users").is_err());
    }
}
