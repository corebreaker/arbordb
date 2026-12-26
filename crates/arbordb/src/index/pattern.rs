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
//! The check of an index takes every entity that its pattern matches instead,
//! each with the path that names it ([`Pattern::entities`]).

use crate::{
    codec::ArchivedDir,
    engine::{child_of, entry_split, EntryBytes, EntryKind, Reached},
    error::{AdbError, AdbResult},
    path::APath,
    AKey,
};

use redb::ReadableTable;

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
    /// root pattern.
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

    /// The depth (number of access-path levels) at which this pattern's entities
    /// sit. An entity can lie at or under a root only if this is at least the
    /// root's length.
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
            PatternSeg::Lit(name) if matches!(name.as_str(), "." | "..") => Some(name.as_str()),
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

    /// The keys of the entities this pattern matches that lie on the same
    /// root-to-a-node line as `scope` (the path a mutation touched).
    pub(crate) fn affected_entities<R>(&self, data: &R, scope: &APath) -> AdbResult<Vec<AKey>>
    where
        R: ReadableTable<u128, EntryBytes>, {
        // A mutation has no use for the paths of its entities, and builds none.
        let entities = self.walk(data, scope, (), |(), _| ())?;

        Ok(entities.into_iter().map(|((), entity)| entity).collect())
    }

    /// Every entity this pattern matches, each with the access path that leads to it, in the order of these paths.
    pub(super) fn entities<R>(&self, data: &R) -> AdbResult<Vec<(APath, AKey)>>
    where
        R: ReadableTable<u128, EntryBytes>, {
        self.walk(data, &APath::root(), APath::root(), |path, name| path.child_name(name))
    }

    /// The entities this pattern matches that lie on the root-to-a-node line of `scope`, in the order of their paths,
    /// each with what `child` makes of the names that lead to it:
    /// from `root`, what stands for the root, it takes what stands for a directory, and the name of a child there.
    fn walk<R, T>(&self, data: &R, scope: &APath, root: T, child: impl Fn(&T, &str) -> T) -> AdbResult<Vec<(T, AKey)>>
    where
        R: ReadableTable<u128, EntryBytes>, {
        let scope = scope.names();

        let mut entities = Vec::new();
        let mut reached = Reached::default();

        // The a-nodes left to visit, each with the number of segments that lead to it: no call for each step down,
        // since nothing limits how deep a pattern goes, nor how deep directories are nested.
        let mut left = vec![(root, AKey::ROOT, 0)];
        while let Some((trail, akey, depth)) = left.pop() {
            // Every pattern segment consumed: `akey` is a matched entity.
            let Some(seg) = self.segs.get(depth) else {
                entities.push((trail, akey));

                continue;
            };

            let name = match (seg, scope.get(depth)) {
                // Within `scope`, this segment must equal the path the mutation
                // took; otherwise the entity is on a different branch.
                (PatternSeg::Lit(name), Some(taken)) if taken.as_str() != name => continue,
                (PatternSeg::Lit(name), _) => name.as_str(),
                // The wildcard binds to the one child the mutation descended into.
                (PatternSeg::Star, Some(taken)) => taken.as_str(),
                // Past the mutation's path: it sits above these entities, so
                // every child is in scope, the first one next.
                (PatternSeg::Star, None) => {
                    let children = Self::children(data, akey, |name| child(&trail, name))?;

                    // No other arm notes where it goes: it follows one name, and the walk ends with the pattern.
                    // This one takes every child: where several names lead to one directory,
                    // the a-nodes left to visit would multiply at each wildcard.
                    if !children.is_empty() {
                        reached.enter(akey)?;
                    }

                    left.extend(children.into_iter().rev().map(|(trail, akey)| (trail, akey, depth + 1)));

                    continue;
                }
            };

            left.extend(child_of(data, akey, name)?.map(|akey| (child(&trail, name), akey, depth + 1)));
        }

        Ok(entities)
    }

    /// The child keys of directory `akey`, each with what `named` makes of its name
    /// (none if the directory is absent, or is not one).
    fn children<R, T>(data: &R, akey: AKey, named: impl Fn(&str) -> T) -> AdbResult<Vec<(T, AKey)>>
    where
        R: ReadableTable<u128, EntryBytes>, {
        // Borrowed in place: only the child keys are kept, and what `named` makes of the names.
        let Some(entry) = data.get(u128::from(akey))? else {
            return Ok(Vec::new());
        };

        let (kind, payload) = entry_split(entry.value())?;
        if kind != EntryKind::Dir {
            return Ok(Vec::new());
        }

        Ok(ArchivedDir::new(payload)?
            .entries()?
            .into_iter()
            .map(|(name, child)| (named(name), child))
            .collect())
    }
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
        let file = file_entry(&encode(&Value::Leaf(Scalar::Null), Depth::default()).unwrap());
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

            data.insert(u128::from(akey), dir_entry(&encode_dir(&children)).as_slice())
                .unwrap();
        }

        test(&data);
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
    fn every_entity_of_a_pattern_comes_with_the_path_that_leads_to_it() {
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
                let (found, entities): (Vec<_>, Vec<_>) = parsed.entities(data).unwrap().into_iter().unzip();
                assert_eq!(
                    found,
                    paths.iter().map(|at| path(at)).collect::<Vec<_>>(),
                    "'{pattern}'"
                );

                // They are those that a mutation of the root affects, in the same order.
                let affected = parsed.affected_entities(data, &APath::root()).unwrap();
                assert_eq!(affected, entities, "'{pattern}'");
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
        let mut entry = dir_entry(&encode_dir(&root));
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
