//! [`VPath`]: an intra-value navigation path of field names and list indices.

use std::{
    fmt::{from_fn, Debug, Display, Formatter, Result as FmtResult},
    ops::{Div, DivAssign},
    str::FromStr,
};

use smallvec::SmallVec;

use super::{functions::read_steps, segment::Segment, steps::Steps, PathTail};

use crate::error::{AdbError, AdbResult};

/// A parsed value-path identifying a vnode inside a stored [`Value`](crate::Value).
///
/// Object fields are named (`a/b`); list elements are indexed (`a/t[5]`). It is
/// the intra-value navigation path — the counterpart of an
/// [`APath`](super::APath), which addresses a whole value and carries no index.
///
/// Its text never starts with a `/`, as that of an `APath` may: parsing one that does fails with
/// [`InvalidPath`](AdbError::InvalidPath), which catches `/users/alice` where a `VPath` is expected.
///
/// The path of an entry of a [`Map`](crate::data::Map) holds its key whole, as one name, whatever the key:
/// `.` and `..` included, which [`push_name`](Self::push_name) takes for steps, as the text of a path does.
/// The text of such a path (its [`Display`]) reads back as another path, or as none.
///
/// A path of more than a few segments shares those of the one it goes on from, rather than copy them:
/// a path one step further down ([`child_name`](Self::child_name), [`child_index`](Self::child_index))
/// takes the same time and the same memory, however deep it leads.
#[derive(Clone, PartialEq, Eq, Hash, Default)]
pub struct VPath {
    /// The path's segments (named fields and list indices), from root to leaf.
    pub(super) steps: Steps,
}

impl VPath {
    /// The root path (empty), identifying the whole value.
    #[inline]
    pub fn root() -> Self {
        Self::default()
    }

    /// Parses a path string such as `a/b[12]/x`.
    pub fn parse(s: &str) -> AdbResult<Self> {
        s.parse()
    }

    /// Returns `true` if this is the root (empty) path.
    #[inline]
    pub fn is_root(&self) -> bool {
        self.steps.len() == 0
    }

    /// The number of segments.
    #[inline]
    pub fn len(&self) -> usize {
        self.steps.len()
    }

    /// Returns `true` if there are no segments (the root path).
    #[inline]
    pub fn is_empty(&self) -> bool {
        self.is_root()
    }

    /// The path's segments, in order.
    ///
    /// A path that shares some with the one it goes on from gathers them all the first time that it is asked,
    /// then keeps them for as long as it lives. [`len`](Self::len) and [`last`](Self::last) gather nothing.
    pub fn segments(&self) -> &[Segment] {
        self.steps.all()
    }

    /// The path's segments, from the last one up to the first, gathered nowhere.
    pub(crate) fn upward(&self) -> impl Iterator<Item = &Segment> {
        self.steps.upward()
    }

    /// The last segment, if any.
    #[inline]
    pub fn last(&self) -> Option<&Segment> {
        self.steps.last()
    }

    /// The segment that leads down from the vnode `steps` steps along this path, unless the path ends there.
    /// It takes as long as that segment stands far from the last one.
    pub(crate) fn segment(&self, steps: usize) -> Option<&Segment> {
        let after = self.len().checked_sub(steps + 1)?;

        self.upward().nth(after)
    }

    /// Whether this path remembers where its vnode stands in a tree that a longer path was followed down.
    #[cfg(test)]
    pub(crate) fn remembers(&self) -> bool {
        matches!(&self.steps, Steps::Below(step) if step.remembers())
    }

    /// Appends a named segment: `.` is a no-op, and `..` drops the preceding segment, if any.
    /// Any other name is kept whole, as one segment, even one that the text of a path cannot carry as one name:
    /// the empty name, or one that holds a `/`, a `[` or a `]`, which the text reads as the end of a name,
    /// or as the bounds of a list index. The text of such a path (its [`Display`]) reads back as another path,
    /// or as none.
    pub fn push_name(&mut self, name: impl AsRef<str>) {
        match name.as_ref() {
            "." => {}
            ".." => _ = self.steps.pop(),
            name => self.steps.push(Segment::Name(name.into())),
        }
    }

    /// Appends an indexed segment.
    pub fn push_index(&mut self, index: u64) {
        self.steps.push(Segment::Index(index));
    }

    /// Returns a copy of this path with a named segment appended, as [`push_name`](Self::push_name) appends it.
    #[inline]
    pub fn child_name(&self, name: impl AsRef<str>) -> Self {
        match name.as_ref() {
            "." => self.clone(),
            ".." => self.parent().unwrap_or_default(),
            name => self.child(Segment::Name(name.into())),
        }
    }

    /// Returns a copy of this path with a named segment appended that holds `key` whole, as one name:
    /// the path of the entry of a map at that key.
    /// A key is data, any string: unlike [`child_name`](Self::child_name), it takes none for a step,
    /// `.` and `..` included, at which a map would reach itself and the vnode that holds it.
    /// The text of such a path (its [`Display`]) reads back as another path, or as none.
    #[inline]
    pub(crate) fn child_key(&self, key: impl AsRef<str>) -> Self {
        self.child(Segment::Name(key.as_ref().into()))
    }

    /// Returns a copy of this path with an indexed segment appended.
    #[inline]
    pub fn child_index(&self, index: u64) -> Self {
        self.child(Segment::Index(index))
    }

    /// Returns a copy of this path with `segment` appended, a name whole, as [`child_key`](Self::child_key) has it.
    #[inline]
    pub(crate) fn child(&self, segment: Segment) -> Self {
        Self {
            steps: self.steps.child(segment),
        }
    }

    /// Appends `tail`'s segments in place.
    pub fn inplace_join(&mut self, tail: &VPath) {
        for segment in tail.segments() {
            self.steps.push(segment.clone());
        }
    }

    /// Returns this path followed by `tail`'s segments — `tail` resolved relative
    /// to `self`. Joining segment lists (rather than path strings) keeps index
    /// segments unambiguous, since they attach to a name without a separator.
    pub fn join(&self, tail: &VPath) -> Self {
        let mut path = self.clone();
        path.inplace_join(tail);

        path
    }

    /// The parent path, or `None` for the root.
    pub fn parent(&self) -> Option<VPath> {
        let len = self.len().checked_sub(1)?;

        Some(self.prefix(len))
    }

    /// The path made of the first `len` segments of this one: the path of the vnode `len` steps down along it.
    pub(crate) fn prefix(&self, len: usize) -> VPath {
        Self {
            steps: self.steps.prefix(len),
        }
    }

    /// The text of the last `len` segments of this path, after a `…/` that stands for those above them,
    /// or its whole text where it has no more. It takes no longer to write, however long the path is.
    pub(crate) fn end(&self, len: usize) -> impl Display {
        from_fn(move |f| {
            if self.len() > len {
                f.write_str("…/")?;
            }

            write_upward(self.upward().take(len), f)
        })
    }

    /// Whether a vnode stands at this path in every value where one stands at `other`:
    /// this path is `other` itself, or one above it, as the root is above every path,
    /// or it leads to an element of a list that comes before the one on the way to `other`.
    /// For any other path, some value holds a vnode at `other` and none at this one.
    pub(crate) fn stands_wherever(&self, other: &VPath) -> bool {
        let Some((last, lead)) = self.segments().split_last() else {
            return true;
        };

        let Some(rest) = other.segments().strip_prefix(lead) else {
            return false;
        };

        match (last, rest.first()) {
            // A list that holds an element holds each one before it.
            (Segment::Index(index), Some(Segment::Index(reached))) => index <= reached,
            (last, next) => Some(last) == next,
        }
    }
}

/// `a / b` appends `b` to `a` — a path tail joins segment-wise (`a / b`), a string
/// tail adds one field name (`a / "x"`). Either side may be owned or borrowed; see
/// [`PathTail`].
impl<T: PathTail> Div<T> for VPath {
    type Output = VPath;

    fn div(mut self, rhs: T) -> VPath {
        rhs.append_to(&mut self);
        self
    }
}

impl<T: PathTail> Div<T> for &VPath {
    type Output = VPath;

    fn div(self, rhs: T) -> VPath {
        let mut path = self.clone();
        rhs.append_to(&mut path);
        path
    }
}

impl<T: PathTail> DivAssign<T> for VPath {
    fn div_assign(&mut self, rhs: T) {
        rhs.append_to(self);
    }
}

impl<T: PathTail> DivAssign<T> for &mut VPath {
    fn div_assign(&mut self, rhs: T) {
        rhs.append_to(self);
    }
}

impl FromStr for VPath {
    type Err = AdbError;

    fn from_str(s: &str) -> AdbResult<Self> {
        if s.is_empty() {
            return Ok(VPath::root());
        }

        Ok(VPath {
            steps: read_steps(s)?,
        })
    }
}

impl Display for VPath {
    fn fmt(&self, f: &mut Formatter<'_>) -> FmtResult {
        write_upward(self.upward(), f)
    }
}

/// Writes the text of the path of `segments`, given from the last one up.
fn write_upward<'a>(segments: impl Iterator<Item = &'a Segment>, f: &mut Formatter<'_>) -> FmtResult {
    let segments: SmallVec<&Segment, 8> = segments.collect();

    let mut first = true;
    for segment in segments.into_iter().rev() {
        match segment {
            Segment::Name(name) => {
                if !first {
                    f.write_str("/")?;
                }
                f.write_str(name)?;
            }
            Segment::Index(index) => write!(f, "[{index}]")?,
        }

        first = false;
    }

    Ok(())
}

impl Debug for VPath {
    fn fmt(&self, f: &mut Formatter<'_>) -> FmtResult {
        write!(f, "VPath(\"{self}\")")
    }
}

#[cfg(test)]
mod tests {
    use std::assert_matches;

    use super::*;
    use crate::{data::Scalar, value::Value};

    fn segs(path: &VPath) -> &[Segment] {
        path.segments()
    }

    /// The text of the path that `text` reads as, or what is wrong in it where it is none.
    fn told(text: &str) -> String {
        match VPath::parse(text) {
            Ok(path) => path.to_string(),
            Err(AdbError::InvalidPath(refusal)) => refusal,
            Err(error) => unreachable!("{error}"),
        }
    }

    /// The smallest value with a vnode at the path that `segments` make: each object on the way holds one field,
    /// and each list ends at the element on the way.
    /// Every value with a vnode at that path has one wherever this value has one.
    fn smallest_with(segments: &[Segment]) -> Value {
        let Some((step, rest)) = segments.split_first() else {
            return Value::Leaf(Scalar::Null);
        };

        match step {
            Segment::Name(name) => Value::Node([(name.to_string(), smallest_with(rest))].into()),
            Segment::Index(index) => {
                let mut elements = vec![Value::Leaf(Scalar::Null); *index as usize];
                elements.push(smallest_with(rest));

                Value::List(elements)
            }
        }
    }

    #[test]
    fn parses_and_displays() {
        let p = VPath::parse("a/t[5]/x").unwrap();

        assert_eq!(
            segs(&p),
            &[
                Segment::Name("a".into()),
                Segment::Name("t".into()),
                Segment::Index(5),
                Segment::Name("x".into()),
            ]
        );

        assert_eq!(p.to_string(), "a/t[5]/x");
    }

    #[test]
    fn root_roundtrips() {
        let p = VPath::parse("").unwrap();

        assert!(p.is_root());
        assert_eq!(p.to_string(), "");
    }

    #[test]
    fn leading_index_and_nested() {
        let p = VPath::parse("[3]/a[0][1]").unwrap();

        assert_eq!(
            segs(&p),
            &[
                Segment::Index(3),
                Segment::Name("a".into()),
                Segment::Index(0),
                Segment::Index(1),
            ]
        );

        assert_eq!(p.to_string(), "[3]/a[0][1]");
    }

    #[test]
    fn rejects_empty_segments() {
        assert!(VPath::parse("a//b").is_err());
        assert!(VPath::parse("/a").is_err());
    }

    #[test]
    fn normalizes_dot_and_dotdot() {
        assert_eq!(VPath::parse("a/./b").unwrap(), VPath::parse("a/b").unwrap());
        assert_eq!(VPath::parse("a/b/../c").unwrap().to_string(), "a/c");
        assert_eq!(VPath::parse("a/x[2]/../y").unwrap().to_string(), "a/x/y");
        assert!(VPath::parse("a/..").unwrap().is_root());
        assert_eq!(VPath::parse(".").unwrap(), VPath::root());
    }

    #[test]
    fn dotdot_drops_the_segment_before_it_however_long_the_path_is() {
        for (text, read) in [
            ("a/b/c/..", "a/b"),
            ("a/b/c/d/../../e", "a/b/e"),
            ("a/b/c/../../..", ""),
            ("a[0][1]/b/../..", "a[0]"),
            ("a[0][1][2][3]/../x/../..", "a[0][1]"),
            ("../a", "'../a' rises above the root"),
            ("a/b/c/../../../../d", "'a/b/c/../../../../d' rises above the root"),
        ] {
            assert_eq!(told(text), read, "{text}");
        }
    }

    #[test]
    fn a_text_that_is_no_path_is_refused_for_what_is_wrong_in_it() {
        for (text, refusal) in [
            ("/", "'/' starts with a '/', which only an access path may do"),
            ("/a", "'/a' starts with a '/', which only an access path may do"),
            ("//a", "'//a' starts with a '/', which only an access path may do"),
            ("a/", "empty segment in 'a/'"),
            ("a//b", "empty segment in 'a//b'"),
            ("]", "reserved character in segment ']' of ']'"),
            ("a/b]c/d", "reserved character in segment 'b]c' of 'a/b]c/d'"),
            ("a]b[0]", "reserved character in segment 'a]b' of 'a]b[0]'"),
            (".[0]", "reserved segment '.' in '.[0]'"),
            ("a/..[0]", "reserved segment '..' in 'a/..[0]'"),
            ("a[0]x", "expected '[' in segment of 'a[0]x'"),
            ("a[0]]", "expected '[' in segment of 'a[0]]'"),
            ("a[0", "unclosed '[' in 'a[0'"),
            ("a[0/b]", "unclosed '[' in 'a[0/b]'"),
            ("a[]", "invalid index '' in 'a[]'"),
            ("a[-1]", "invalid index '-1' in 'a[-1]'"),
            ("[[0]]", "invalid index '[0' in '[[0]]'"),
        ] {
            assert_eq!(told(text), refusal, "{text}");
        }
    }

    #[test]
    fn dotdot_above_the_root_is_rejected() {
        assert!(VPath::parse("..").is_err());
        assert!(VPath::parse("a/../..").is_err());
    }

    #[test]
    fn dot_and_dotdot_are_reserved_names() {
        // Only the exact tokens are special; `.foo` stays an ordinary name.
        assert!(VPath::parse("..[0]").is_err());
        assert_eq!(segs(&VPath::parse(".foo").unwrap()), &[Segment::Name(".foo".into())]);
    }

    #[test]
    fn div_operator_joins() {
        let a = VPath::parse("a/b").unwrap();
        let b = VPath::parse("c[0]/d").unwrap();

        assert_eq!((&a / &b).to_string(), "a/b/c[0]/d");
        assert_eq!((a.clone() / b.clone()).to_string(), "a/b/c[0]/d");
        // Joining the root is the identity.
        assert_eq!(a.clone() / VPath::root(), a);
    }

    #[test]
    fn last_and_parent() {
        let p = VPath::parse("a/b[3]").unwrap();

        assert_eq!(p.last(), Some(&Segment::Index(3)));
        assert_eq!(p.parent().unwrap().to_string(), "a/b");
        assert!(VPath::root().last().is_none());
        assert!(VPath::root().parent().is_none());
    }

    #[test]
    fn a_prefix_keeps_the_leading_segments() {
        let p = VPath::parse("a/b[3]/c").unwrap();

        assert!(p.prefix(0).is_root());
        assert_eq!(p.prefix(2).to_string(), "a/b");
        assert_eq!(p.prefix(3).to_string(), "a/b[3]");
        assert_eq!(p.prefix(4), p);
    }

    #[test]
    fn the_end_of_a_path_tells_its_last_segments_alone() {
        let p = VPath::parse("a/b[3]/c").unwrap();

        for (len, end) in [
            (0, "…/"),
            (1, "…/c"),
            (2, "…/[3]/c"),
            (3, "…/b[3]/c"),
            (4, "a/b[3]/c"),
            (5, "a/b[3]/c"),
        ] {
            assert_eq!(p.end(len).to_string(), end, "{len} segments");
        }

        // Past the few segments that a path holds itself, each one below the path that it shares.
        let long = (0..40).fold(VPath::root(), |path, index| path.child_index(index));
        assert_eq!(long.end(3).to_string(), "…/[37][38][39]");
        assert_eq!(long.end(40).to_string(), long.to_string());
        assert_eq!(VPath::root().end(1).to_string(), "");
    }

    #[test]
    fn a_path_stands_wherever_one_below_it_does_and_an_element_wherever_a_later_one_does() {
        let stands = |path: &str, other: &str| {
            VPath::parse(path)
                .unwrap()
                .stands_wherever(&VPath::parse(other).unwrap())
        };

        // The path itself, one above it, the root included, or an element before the one it goes through.
        for (path, other) in [
            ("total", "total"),
            ("stats", "stats/sum"),
            ("", "total"),
            ("", ""),
            ("tags[0]", "tags[1]"),
            ("tags[0]", "tags[2]/x"),
            ("t[1][0]", "t[1][3]"),
        ] {
            assert!(stands(path, other), "'{path}' and '{other}'");
        }

        // One below it, beside it, at a later element, below another element, or in a container of the other kind.
        for (path, other) in [
            ("stats/sum", "stats"),
            ("total", ""),
            ("total", "sum"),
            ("stats/sum", "stats/total"),
            ("tags[1]", "tags[0]"),
            ("tags[0]/x", "tags[1]/x"),
            ("t[0][0]", "t[1][0]"),
            ("tags[0]", "tags/x"),
            ("tags/x", "tags[0]"),
        ] {
            assert!(!stands(path, other), "'{path}' and '{other}'");
        }
    }

    #[test]
    fn a_path_stands_wherever_another_does_where_the_smallest_value_with_the_other_has_it() {
        let steps = [
            Segment::Name("a".into()),
            Segment::Name("b".into()),
            Segment::Index(0),
            Segment::Index(1),
            Segment::Index(2),
        ];

        // Every path of three segments at most.
        let mut paths = vec![VPath::root()];
        let mut longest = 0..1;

        for _ in 0..3 {
            for at in longest.clone() {
                for step in &steps {
                    let mut path = paths[at].clone();
                    path.steps.push(step.clone());
                    paths.push(path);
                }
            }

            longest = longest.end..paths.len();
        }

        assert_eq!(paths.len(), 1 + 5 + 25 + 125);

        for other in &paths {
            let smallest = smallest_with(other.segments());

            for path in &paths {
                assert_eq!(
                    path.stands_wherever(other),
                    smallest.subtree(path).is_some(),
                    "'{path}' and '{other}'"
                );
            }
        }
    }

    #[test]
    fn debug_shows_the_path_string() {
        let p = VPath::parse("a/b[0]").unwrap();

        assert_eq!(format!("{p:?}"), "VPath(\"a/b[0]\")");
    }

    #[test]
    fn div_operator_appends_names_and_paths() {
        let base = VPath::parse("users").unwrap();

        // A string tail is a single field name; chaining builds a path.
        assert_eq!((base.clone() / "alice" / "age").to_string(), "users/alice/age");
        assert_eq!((&base / "alice").to_string(), "users/alice");
        assert_eq!((base.clone() / String::from("bob")).to_string(), "users/bob");

        // A path tail still joins segment-wise, indices included.
        assert_eq!(
            (base.clone() / VPath::parse("t[0]/x").unwrap()).to_string(),
            "users/t[0]/x"
        );

        // `.`/`..` in a name tail normalize like `child_name`.
        assert_eq!((base.clone() / "alice" / "..").to_string(), "users");

        // `/=` appends in place, for names or paths.
        let mut p = VPath::parse("a").unwrap();
        p /= "b";
        p /= VPath::parse("c[1]").unwrap();
        assert_eq!(p.to_string(), "a/b/c[1]");
    }

    #[test]
    fn parse_rejects_reserved_characters_and_stray_indices() {
        // A `]` (or `/`, `[`) inside a name is reserved.
        assert!(VPath::parse("a]b").is_err());
        // Text after a closed index must start a new bracketed index.
        assert!(VPath::parse("a[0]x").is_err());
    }

    #[test]
    fn len_is_empty_and_join() {
        let p = VPath::parse("a/b[3]").unwrap();
        assert_eq!(p.len(), 3);
        assert!(!p.is_empty());

        assert_eq!(VPath::root().len(), 0);
        assert!(VPath::root().is_empty());

        // `join` merges segment lists (distinct from `/`, which appends name-wise).
        let joined = VPath::parse("a").unwrap().join(&VPath::parse("b[0]").unwrap());
        assert_eq!(joined.to_string(), "a/b[0]");

        // `/=` also applies when the left side is a `&mut VPath`.
        let mut base = VPath::parse("a").unwrap();
        let mut via_ref: &mut VPath = &mut base;
        via_ref /= "b";
        assert_eq!(base.to_string(), "a/b");
    }

    #[test]
    fn parse_rejects_an_index_that_is_not_a_number() {
        assert_matches!(VPath::parse("t[x]"), Err(AdbError::InvalidPath(_)));
    }

    #[test]
    fn push_name_keeps_whole_a_name_that_the_text_of_a_path_cannot_carry() {
        // The empty name reads back as the root, or as no path at all past the first segment.
        assert_eq!(VPath::root().child_name("").segments(), &[Segment::Name("".into())]);
        assert!(
            VPath::parse(&VPath::root().child_name("").to_string())
                .unwrap()
                .is_root()
        );
        assert!(VPath::parse(&VPath::parse("a").unwrap().child_name("").to_string()).is_err());

        // A `/` ends a name, a `[` opens a list index, and a `]` alone is refused.
        let read_back = |name: &str| VPath::parse(&VPath::root().child_name(name).to_string());

        assert_eq!(read_back("a/b").unwrap(), VPath::parse("a/b").unwrap());
        assert_eq!(
            read_back("t[0]").unwrap().segments(),
            &[Segment::Name("t".into()), Segment::Index(0)]
        );
        assert!(read_back("a]").is_err());
        assert!(read_back("a[").is_err());
    }

    #[test]
    fn child_key_keeps_any_key_whole_as_one_name_even_a_step() {
        let tags = VPath::parse("tags").unwrap();

        for key in [".", "..", "", "a/b", "t[0]", "a"] {
            assert_eq!(
                tags.child_key(key).segments(),
                &[Segment::Name("tags".into()), Segment::Name(key.into())],
                "{key:?}"
            );
        }

        // `child_name` takes `.` for the path itself, and `..` for its parent.
        assert_eq!(tags.child_name("."), tags);
        assert!(tags.child_name("..").is_root());

        // The text of the path of such a key reads back as another path, or as none.
        assert_eq!(VPath::parse(&tags.child_key(".").to_string()).unwrap(), tags);
        assert!(VPath::parse(&tags.child_key("..").to_string()).unwrap().is_root());
        assert!(VPath::parse(&VPath::root().child_key("..").to_string()).is_err());
    }

    #[test]
    fn push_name_skips_a_current_directory_dot() {
        let mut path = VPath::parse("a").unwrap();
        path.push_name(".");

        assert_eq!(path.to_string(), "a");
    }

    #[test]
    fn a_path_grows_in_place_into_the_one_made_below_it_however_long_it_is() {
        // Up to the few segments that a path holds itself, then past them.
        let mut path = VPath::root();
        for index in 0..20 {
            let below = path.child_name("t").child_index(index);
            path.push_name("t");
            path.push_index(index);

            assert_eq!(path, below);
        }

        assert_eq!(path.len(), 40);
        assert_eq!(path.end(4).to_string(), "…/t[18]/t[19]");
    }
}
