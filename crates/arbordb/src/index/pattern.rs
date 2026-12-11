//! Index scope patterns: which entities an index covers, and which a write touched.
//!
//! A pattern is a slash-separated access path in which a `*` segment is a wildcard
//! matching any single child (`users/*` selects every direct child of `users`);
//! every other segment matches literally. It is not recursive — `*` spans exactly
//! one level — and the empty pattern matches the table root (one entity).
//!
//! Given the access path a mutation touched, [`Pattern::affected_entities`]
//! returns exactly the matching entities on that path's root-to-a-node line — the
//! only ones whose indexed columns the mutation could have changed. The walk is
//! pruned to that line, so it visits only nodes the mutation could affect.

use crate::{
    codec::ArchivedDir,
    engine::{entry_split, EntryBytes, EntryKind},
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
        let mut out = Vec::new();
        self.walk(data, 0, AKey::ROOT, scope.names(), 0, &mut out)?;

        Ok(out)
    }

    fn walk<R>(
        &self,
        data: &R,
        si: usize,
        cur: AKey,
        scope: &[smol_str::SmolStr],
        depth: usize,
        out: &mut Vec<AKey>,
    ) -> AdbResult<()>
    where
        R: ReadableTable<u128, EntryBytes>, {
        // Every pattern segment consumed: `cur` is a matched entity.
        if si == self.segs.len() {
            out.push(cur);

            return Ok(());
        }

        match &self.segs[si] {
            PatternSeg::Lit(name) => {
                // Within `scope`, this segment must equal the path the mutation
                // took; otherwise the entity is on a different branch.
                if depth < scope.len() && scope[depth].as_str() != name {
                    return Ok(());
                }

                if let Some(child) = crate::engine::child_of(data, cur, name)? {
                    self.walk(data, si + 1, child, scope, depth + 1, out)?;
                }
            }
            PatternSeg::Star => {
                if depth < scope.len() {
                    // The wildcard binds to the one child the mutation descended into.
                    if let Some(child) = crate::engine::child_of(data, cur, scope[depth].as_str())? {
                        self.walk(data, si + 1, child, scope, depth + 1, out)?;
                    }
                } else {
                    // Past the mutation's path: it sits above these entities, so
                    // every child is in scope.
                    for child in Self::children(data, cur)? {
                        self.walk(data, si + 1, child, scope, depth + 1, out)?;
                    }
                }
            }
        }

        Ok(())
    }

    /// The child keys of directory `akey` (empty if it is absent or not a directory).
    fn children<R>(data: &R, akey: AKey) -> AdbResult<Vec<AKey>>
    where
        R: ReadableTable<u128, EntryBytes>, {
        // Borrowed in place: only the child keys are kept.
        let Some(entry) = data.get(u128::from(akey))? else {
            return Ok(Vec::new());
        };

        let (kind, payload) = entry_split(entry.value())?;
        if kind != EntryKind::Dir {
            return Ok(Vec::new());
        }

        Ok(ArchivedDir::new(payload)?
            // no-coverage:start — only a corrupted directory blob fails this
            .entries()?
            // no-coverage:stop
            .into_iter()
            .map(|(_, child)| child)
            .collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        codec::{encode, encode_dir},
        data::Scalar,
        engine::{data_def, dir_entry, file_entry},
        value::Value,
    };

    use redb::{Database, backends::InMemoryBackend};
    use smol_str::SmolStr;
    use std::collections::BTreeMap;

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

    #[test]
    fn a_pattern_finds_entities_only_on_the_lines_of_the_scopes_it_reaches() {
        let db = Database::builder().create_with_backend(InMemoryBackend::new()).unwrap();
        let txn = db.begin_write().unwrap();
        let mut data = txn.open_table(data_def("t")).unwrap();

        // `users/alice`, `users/bob` and `staff/carol`, three files.
        let [alice, bob, carol, users, staff] = [(); 5].map(|()| AKey::generate());
        let file = file_entry(&encode(&Value::Leaf(Scalar::Null)));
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
        let mut found = 0;

        for pattern in ["", "*", "users/*", "users/bob", "*/carol", "staff/*/x"] {
            let parsed = Pattern::parse(pattern).unwrap();

            for scope in scopes {
                let entities = parsed.affected_entities(&data, &path(scope)).unwrap();
                assert!(
                    entities.is_empty() || parsed.reaches(&path(scope)),
                    "'{pattern}' finds entities on the line of '{scope}', which it does not reach"
                );

                found += entities.len();
            }
        }

        // Entities were found, on the lines of the scopes reached.
        assert!(found > 0);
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
    fn rejects_empty_segments() {
        assert!(Pattern::parse("users//*").is_err());
        assert!(Pattern::parse("/users").is_err());
    }
}
