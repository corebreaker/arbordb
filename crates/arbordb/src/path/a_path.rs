//! [`APath`]: a slash-separated, name-only address of a whole stored value.

use std::{
    fmt::{Debug, Display, Formatter, Result as FmtResult},
    str::FromStr,
};

use smallvec::SmallVec;
use smol_str::SmolStr;

use super::functions::{held_step, is_step, strip_root_slash, validate_name};
use crate::error::{AdbError, AdbResult};

/// The inline capacity of an access path's name buffer. Access paths are short
/// (a value's address in the virtual filesystem), so a small inline buffer keeps
/// the common case off the heap.
const INLINE_NAMES: usize = 3;

/// An access path's name storage: inline up to [`INLINE_NAMES`], heap beyond.
type Names = SmallVec<SmolStr, INLINE_NAMES>;

/// A filesystem-like address of a stored [`Value`](crate::Value).
///
/// An [`APath`] is a slash-separated sequence of **names only** — unlike a
/// [`VPath`](super::VPath), it carries no list index `[i]`, since it addresses a
/// whole value ("a file"), never a scalar inside one. It is resolved from the root of the table,
/// down the directories that its names lead through, to the [`AKey`](crate::AKey) of what stands there.
/// Parsing normalizes `.`/`..` the same way `VPath` does.
///
/// Its text may start with a `/`, as in a file system, which changes nothing: `/users/alice` is `users/alice`,
/// and `/` is the root, as the empty text is. The path keeps no trace of it, and prints without it.
/// The text of a `VPath` may not, so that this `/` tells one from the other where nothing else does, as in a constant:
///
/// ```
/// use arbordb::path::{APath, VPath};
///
/// /// The path of a value in its table.
/// const ALICE: &str = "/users/alice";
/// /// The path of a field in that value.
/// const CITY: &str = "home/city";
///
/// # fn main() -> arbordb::AdbResult<()> {
/// assert_eq!(APath::parse(ALICE)?, APath::parse("users/alice")?);
/// assert_eq!(VPath::parse(CITY)?, VPath::root() / "home" / "city");
/// assert!(VPath::parse(ALICE).is_err());
/// # Ok(())
/// # }
/// ```
#[derive(Clone, PartialEq, Eq, Hash, Default)]
pub struct APath {
    /// The path's names, from root to leaf (empty for the root path).
    names: Names,
}

impl APath {
    /// The root path (empty).
    pub fn root() -> Self {
        Self {
            names: Names::new(),
        }
    }

    /// Parses a path string such as `users/alice`, or `/users/alice`, which is the same path.
    pub fn parse(s: &str) -> AdbResult<Self> {
        s.parse()
    }

    /// Returns `true` if this is the root (empty) path.
    pub fn is_root(&self) -> bool {
        self.names.is_empty()
    }

    /// The number of names.
    pub fn len(&self) -> usize {
        self.names.len()
    }

    /// Returns `true` if there are no names (the root path).
    pub fn is_empty(&self) -> bool {
        self.names.is_empty()
    }

    /// The path's names, in order.
    pub fn names(&self) -> &[SmolStr] {
        &self.names
    }

    /// The last name, if any.
    pub fn last(&self) -> Option<&str> {
        self.names.last().map(SmolStr::as_str)
    }

    /// Appends a name (`.` is a no-op, `..` drops the preceding name).
    pub fn push_name(&mut self, name: impl AsRef<str>) {
        match name.as_ref() {
            "." => {}
            ".." => {
                self.names.pop();
            }
            name => self.names.push(name.into()),
        }
    }

    /// Appends `name`, under which a directory holds an a-node, for this path to be the one of that a-node.
    /// It fails with [`Corrupt`](AdbError::Corrupt) where a path takes the name for a step, which leads elsewhere:
    /// no a-node of a sound table has such a name.
    #[inline]
    pub(crate) fn push_held_name(&mut self, name: &str) -> AdbResult<()> {
        if is_step(name) {
            return Err(held_step(name));
        }

        self.names.push(name.into());

        Ok(())
    }

    /// Returns a copy of this path with a name appended.
    pub fn child_name(&self, name: impl AsRef<str>) -> Self {
        let mut path = self.clone();
        path.push_name(name);
        path
    }

    /// Returns this path followed by `tail`'s names.
    pub fn join(&self, tail: &APath) -> Self {
        let mut names = self.names.clone();
        names.extend(tail.names.iter().cloned());

        APath {
            names,
        }
    }

    /// This path without its first names, as many as `depth`: the one that leads to the same place from theirs.
    pub(crate) fn below(self, depth: usize) -> Self {
        Self {
            names: self.names.into_iter().skip(depth).collect(),
        }
    }

    /// The parent path, or `None` for the root.
    pub fn parent(&self) -> Option<APath> {
        if self.names.is_empty() {
            None
        } else {
            Some(APath {
                names: self.names[..self.names.len() - 1].iter().cloned().collect(),
            })
        }
    }

    /// Splits into the parent path and the last name, or `None` for the root.
    pub(crate) fn split_last(&self) -> Option<(APath, &str)> {
        self.names.split_last().map(|(last, head)| {
            (
                APath {
                    names: head.iter().cloned().collect(),
                },
                last.as_str(),
            )
        })
    }
}

impl FromStr for APath {
    type Err = AdbError;

    fn from_str(s: &str) -> AdbResult<Self> {
        let text = strip_root_slash(s);
        if text.is_empty() {
            return Ok(APath::root());
        }

        let mut names = Names::new();
        for token in text.split('/') {
            match token {
                "" => return Err(AdbError::InvalidPath(format!("empty segment in '{s}'"))),
                "." => {} // current path — a no-op
                ".." => {
                    if names.pop().is_none() {
                        return Err(AdbError::InvalidPath(format!("'{s}' rises above the root")));
                    }
                }
                name => {
                    // An access path has no list index; `validate_name` rejects `[`/`]`.
                    validate_name(name, s)?;
                    names.push(name.into());
                }
            }
        }

        Ok(APath {
            names,
        })
    }
}

impl Display for APath {
    fn fmt(&self, f: &mut Formatter<'_>) -> FmtResult {
        let mut first = true;
        for name in &self.names {
            if !first {
                f.write_str("/")?;
            }
            f.write_str(name)?;

            first = false;
        }

        Ok(())
    }
}

impl Debug for APath {
    fn fmt(&self, f: &mut Formatter<'_>) -> FmtResult {
        write!(f, "APath(\"{self}\")")
    }
}

#[cfg(test)]
mod tests {
    use std::assert_matches;

    use super::*;

    #[test]
    fn parses_and_displays() {
        let p = APath::parse("users/alice").unwrap();

        assert_eq!(p.names(), &[SmolStr::new("users"), SmolStr::new("alice")]);
        assert_eq!(p.to_string(), "users/alice");
        assert_eq!(p.last(), Some("alice"));
    }

    #[test]
    fn root_roundtrips() {
        let p = APath::parse("").unwrap();

        assert!(p.is_root());
        assert!(p.is_empty());
        assert_eq!(p.to_string(), "");
        assert!(p.last().is_none());
        assert!(p.parent().is_none());
    }

    #[test]
    fn a_text_may_start_with_a_slash_which_the_path_does_not_keep() {
        for (text, same) in [
            ("/users/alice", "users/alice"),
            ("/users", "users"),
            ("/", ""),
            ("/.", ""),
            ("/./a", "a"),
            ("/a/..", ""),
            ("/a/../b", "b"),
        ] {
            let path = APath::parse(text).unwrap();

            assert_eq!(path, APath::parse(same).unwrap(), "{text}");
            assert_eq!(path.to_string(), same, "{text}");
        }
    }

    #[test]
    fn a_text_that_is_no_path_is_refused_for_what_is_wrong_in_it() {
        // What follows the `/` that a text may start with is refused as it is without it, and told with it.
        for (text, refusal) in [
            ("a//b", "empty segment in 'a//b'"),
            ("a/", "empty segment in 'a/'"),
            ("/a/", "empty segment in '/a/'"),
            ("/a//b", "empty segment in '/a//b'"),
            ("//", "empty segment in '//'"),
            ("//a", "empty segment in '//a'"),
            ("///a", "empty segment in '///a'"),
            ("..", "'..' rises above the root"),
            ("/..", "'/..' rises above the root"),
            ("/a/../../b", "'/a/../../b' rises above the root"),
            (
                "users/alice[0]",
                "reserved character in segment 'alice[0]' of 'users/alice[0]'",
            ),
            ("/a[0]", "reserved character in segment 'a[0]' of '/a[0]'"),
        ] {
            assert_matches!(APath::parse(text), Err(AdbError::InvalidPath(told)) if told == refusal, "{text}");
        }
    }

    #[test]
    fn normalizes_dot_and_dotdot() {
        assert_eq!(APath::parse("a/./b").unwrap(), APath::parse("a/b").unwrap());
        assert_eq!(APath::parse("a/b/../c").unwrap().to_string(), "a/c");
        assert!(APath::parse("a/..").unwrap().is_root());
        assert!(APath::parse("..").is_err());
    }

    #[test]
    fn child_join_and_parent() {
        let base = APath::parse("users").unwrap();

        assert_eq!(base.child_name("alice").to_string(), "users/alice");
        assert_eq!(
            base.join(&APath::parse("bob/pet").unwrap()).to_string(),
            "users/bob/pet"
        );
        assert_eq!(base.child_name("alice").parent().unwrap(), base);
    }

    #[test]
    fn a_path_below_its_first_names_holds_the_others() {
        let path = APath::parse("a/b/c/d/e").unwrap();

        for (depth, below) in [(0, "a/b/c/d/e"), (1, "b/c/d/e"), (4, "e"), (5, "")] {
            assert_eq!(path.clone().below(depth), APath::parse(below).unwrap());
        }
    }

    #[test]
    fn debug_shows_the_path_string() {
        let p = APath::parse("a/b").unwrap();

        assert_eq!(format!("{p:?}"), "APath(\"a/b\")");
    }

    #[test]
    fn push_name_normalizes_dot_and_dotdot() {
        let base = APath::parse("a/b").unwrap();

        assert_eq!(base.child_name(".."), APath::parse("a").unwrap());
        assert_eq!(base.child_name("."), base);
        assert_eq!(base.len(), 2);
    }

    #[test]
    fn a_name_that_a_directory_holds_is_kept_whole_and_is_never_a_step() {
        let mut path = APath::parse("a/b").unwrap();

        for name in ["c", "d/e", "t[0]", ""] {
            path.push_held_name(name).unwrap();

            assert_eq!(path.last(), Some(name));
        }
        assert_eq!(path.len(), 6);

        for step in [".", ".."] {
            assert_matches!(path.push_held_name(step), Err(AdbError::Corrupt(_)), "{step}");
        }
        assert_eq!(path.len(), 6);
    }
}
