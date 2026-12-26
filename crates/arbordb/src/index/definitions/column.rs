//! [`IndexColumn`] — one column of an index: an intra-value [`VPath`],
//! the aliases it reads where no vnode stands there, and a sort [`Direction`], with its registry encoding.

use super::{misc::read_string, Direction};
use crate::{
    codec::{self, Reader},
    data::Stored,
    error::AdbResult,
    path::VPath,
};

use std::iter;

/// The flag that the direction byte of a column carries in the registry when the column has aliases,
/// whose paths follow that byte: a `u32` count, then each path.
/// A column without aliases is encoded as ArborDb 1.0.0 encoded every column.
/// That release would read the flag as an unknown direction, and so could decode no registry that holds such a column:
/// registering one makes the database require a feature it lacks (see [`requirement`](crate::index::requirement)).
const ALIASED: u8 = 0x80;

/// One column of an index: the value found at `path` (an intra-value [`VPath`] relative to each indexed entity),
/// else at the first of its aliases where a vnode stands, sorted in `direction`.
///
/// A derived type loads a field missing at its name from the first of its aliases present,
/// where a value stored before the field was renamed holds it.
/// A column of an index that the type declares reads the field's aliases in the same order,
/// and those of the fields that it goes through to reach it (`columns(order.id)`),
/// so that such a value is indexed under the value it loads with, rather than under `Null`.
/// It never reads the field's `default`, though, which the type falls back to where the value misses the field:
/// such a value is indexed under `Null` (see the [module docs](crate::index#defaults)).
///
/// The registry records the path of a column, and each of its aliases, as its text,
/// which carries no empty name, nor one that holds a `/`, a `[` or a `]`, nor the name `.` or `..`:
/// [`VPath::child_name`] takes the first ones as they come, and the path of the entry of a [`Map`](crate::data::Map)
/// holds its key whole, any of them included, but the text of such a path would read back as another path, or as none.
/// A table refuses to create an index with a column that reads such a path
/// ([`InvalidPath`](crate::AdbError::InvalidPath)).
///
/// The column reads an alias only where no vnode stands at any of the paths before it:
/// its own, and the earlier aliases.
/// So it would never read one if a vnode stands at one of those paths wherever one stands at the alias:
/// that path given again, one below it (`stats/sum` after `stats`, or any path after the root),
/// or one that goes through a later element of a list (`tags[1]` after `tags[0]`).
/// A table refuses to create an index with a column that has such an alias
/// ([`SchemaMismatch`](crate::AdbError::SchemaMismatch)).
/// It takes any other, which the column reads in some value: `stats` after `stats/sum`, or `tags[0]` after `tags[1]`.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct IndexColumn {
    /// Path of the column value, relative to a matched entity.
    path:      VPath,
    /// The paths read in turn where no vnode stands at `path`, relative to a matched entity.
    aliases:   Vec<VPath>,
    /// Sort direction for this column.
    direction: Direction,
}

impl IndexColumn {
    /// The fewest bytes that the registry encoding of a column takes: the length of its path, and its direction.
    pub(super) const LEAST_LEN: usize = 4 + 1;

    /// An ascending column over `path`.
    pub fn asc(path: VPath) -> Self {
        Self {
            path,
            aliases: Vec::new(),
            direction: Direction::Asc,
        }
    }

    /// A descending column over `path`.
    pub fn desc(path: VPath) -> Self {
        Self {
            path,
            aliases: Vec::new(),
            direction: Direction::Desc,
        }
    }

    /// The column of an index that a type declares, on the last of `fields`:
    /// the identifiers of a field of the type, then of one of the struct that it holds, and so on.
    /// `stored` tells how the type stores its values, and so the path of the column, and its aliases.
    /// Public only so that the code the derive generates can build it from the user's crate, once it has checked,
    /// in a constant, that each struct on the way stores its field; it is **not** part of the stable API.
    #[doc(hidden)]
    pub fn of_field(stored: Stored, fields: &[&str], direction: Direction) -> Self {
        let mut paths = stored.paths(fields).into_iter();

        Self {
            path: paths.next().expect("a field has a path at least"),
            aliases: paths.collect(),
            direction,
        }
    }

    /// Adds `alias` to the paths the column reads where no vnode stands at its path, nor at an alias added before,
    /// returned for chaining: `IndexColumn::asc(total).with_alias(sum)`.
    /// The first vnode found ends the search, even a `Null` leaf or a container, which reads as `Null`.
    /// A table refuses to create an index with a column that would never read `alias`,
    /// such as one at its path already, or added before (see [`IndexColumn`]).
    ///
    /// ArborDb 1.0.0 cannot read a column with aliases:
    /// a database that registers one requires a feature that release lacks, so it refuses to open it
    /// (see the [module docs](crate::index#aliases)).
    pub fn with_alias(mut self, alias: VPath) -> Self {
        self.aliases.push(alias);
        self
    }

    /// The column value's path, relative to a matched entity.
    pub fn path(&self) -> &VPath {
        &self.path
    }

    /// The paths the column reads in turn where no vnode stands at its [`path`](Self::path),
    /// relative to a matched entity.
    pub fn aliases(&self) -> &[VPath] {
        &self.aliases
    }

    /// This column's sort direction.
    pub fn direction(&self) -> Direction {
        self.direction
    }

    /// The paths the column reads in turn, until a vnode stands at one: its path, then each of its aliases.
    pub(crate) fn paths(&self) -> impl Iterator<Item = &VPath> {
        iter::once(&self.path).chain(&self.aliases)
    }

    /// The first of the paths the column reads ([`paths`](Self::paths)) that the registry cannot record, if any:
    /// one that would not read back as itself from the text that [`encode`](Self::encode) records it as.
    /// [`VPath::child_name`] keeps a name as it comes, and [`VPath::child_key`] any key of a map,
    /// but the text of a path carries no empty name, reads a `/`, a `[` or a `]` as the end of a name,
    /// or as the bounds of a list index, and the name `.` or `..` as a step.
    pub(super) fn unrecordable(&self) -> Option<&VPath> {
        self.paths()
            .find(|path| !VPath::parse(&path.to_string()).is_ok_and(|read| read == **path))
    }

    /// The first of its aliases that the column would never read, if any, preceded by the path that keeps it from it:
    /// the first of the [`paths`](Self::paths) before the alias at which a vnode stands
    /// wherever one stands at the alias ([`VPath::stands_wherever`]), so that the search never goes past that path.
    /// The column reads any other alias in some value: the smallest one with a vnode at the alias
    /// has none at any of the paths before it.
    pub(super) fn unread_alias(&self) -> Option<(&VPath, &VPath)> {
        self.aliases.iter().enumerate().find_map(|(position, alias)| {
            self.paths()
                .take(position + 1)
                .find(|before| before.stands_wherever(alias))
                .map(|before| (before, alias))
        })
    }

    /// Appends the registry encoding of this column to `buf`:
    /// its path, then its direction byte, flagged when the column has aliases, then their count and each of them.
    pub(super) fn encode(&self, buf: &mut Vec<u8>) {
        codec::put_bytes(buf, self.path.to_string().as_bytes());

        if self.aliases.is_empty() {
            buf.push(self.direction.to_byte());

            return;
        }

        buf.push(self.direction.to_byte() | ALIASED);
        codec::put_u32(buf, self.aliases.len() as u32);

        for alias in &self.aliases {
            codec::put_bytes(buf, alias.to_string().as_bytes());
        }
    }

    /// Decodes a column written by [`encode`](Self::encode).
    pub(super) fn decode(r: &mut Reader<'_>) -> AdbResult<Self> {
        let path = VPath::parse(&read_string(r)?)?;
        let byte = r.u8()?;
        let direction = Direction::from_byte(byte & !ALIASED)?;

        let mut aliases = Vec::new();
        if byte & ALIASED != 0 {
            for _ in 0..r.u32()? {
                aliases.push(VPath::parse(&read_string(r)?)?);
            }
        }

        Ok(Self {
            path,
            aliases,
            direction,
        })
    }

    /// Advances `r` past a column written by [`encode`](Self::encode), without parsing any of its paths.
    pub(super) fn skip(r: &mut Reader<'_>) -> AdbResult<()> {
        let _path = r.bytes()?;

        if r.u8()? & ALIASED != 0 {
            for _ in 0..r.u32()? {
                let _alias = r.bytes()?;
            }
        }

        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::AdbError;

    use std::assert_matches;

    fn at(name: &str) -> VPath {
        VPath::root().child_name(name)
    }

    fn encoded(column: &IndexColumn) -> Vec<u8> {
        let mut buf = Vec::new();
        column.encode(&mut buf);

        buf
    }

    #[test]
    fn a_column_reads_its_path_then_each_alias_in_the_order_they_were_added() {
        let column = IndexColumn::desc(at("total"))
            .with_alias(at("sum"))
            .with_alias(at("amount"));

        assert_eq!(column.path(), &at("total"));
        assert_eq!(column.aliases(), [at("sum"), at("amount")]);
        assert_eq!(column.direction(), Direction::Desc);
        assert_eq!(
            column.paths().collect::<Vec<_>>(),
            [&at("total"), &at("sum"), &at("amount")]
        );

        // Aliases are part of the column: the same path without them is another column.
        assert_ne!(column, IndexColumn::desc(at("total")));
        assert!(IndexColumn::asc(at("total")).aliases().is_empty());
    }

    #[test]
    fn a_column_without_aliases_is_encoded_as_every_release_encodes_it() {
        // The path, then the bare direction byte: what ArborDb 1.0.0 wrote and reads.
        for (column, direction) in [(IndexColumn::asc(at("age")), 0), (IndexColumn::desc(at("age")), 1)] {
            let buf = encoded(&column);
            assert_eq!(buf, [&[0, 0, 0, 3][..], b"age", &[direction]].concat());

            let mut r = Reader::new(&buf);
            assert_eq!(IndexColumn::decode(&mut r).unwrap(), column);

            let mut r = Reader::new(&buf);
            IndexColumn::skip(&mut r).unwrap();
            assert!(r.u8().is_err(), "the whole column is skipped");
        }
    }

    #[test]
    fn a_column_with_aliases_flags_its_direction_byte_and_round_trips() {
        let nested = VPath::parse("stats/sum").unwrap();
        let column = IndexColumn::desc(at("total"))
            .with_alias(nested)
            .with_alias(at("amount"));

        let buf = encoded(&column);
        assert_eq!(buf[4 + "total".len()], 1 | ALIASED);

        let mut r = Reader::new(&buf);
        assert_eq!(IndexColumn::decode(&mut r).unwrap(), column);
        assert!(r.u8().is_err(), "the whole column is decoded");

        let mut r = Reader::new(&buf);
        IndexColumn::skip(&mut r).unwrap();
        assert!(r.u8().is_err(), "the whole column is skipped");
    }

    #[test]
    fn a_column_is_unrecordable_at_the_first_path_that_does_not_read_back_from_its_text() {
        // Its text carries any name that holds none of `/`, `[` and `]`, dots included, and any list index.
        let carried = IndexColumn::asc(VPath::parse("stats/.hidden/.../a.b[2]").unwrap())
            .with_alias(VPath::root())
            .with_alias(VPath::parse("[0]/x[1][2]").unwrap());

        assert_eq!(carried.unrecordable(), None);

        // `child_name` keeps any other name whole, which its text would read back as another path, or as none.
        for name in ["", "size/bytes", "tags[0]", "size]", "size["] {
            let path = at("stats").child_name(name);
            assert_ne!(VPath::parse(&path.to_string()).ok(), Some(path.clone()), "{name:?}");

            assert_eq!(IndexColumn::desc(path.clone()).unrecordable(), Some(&path), "{name:?}");

            let aliased = IndexColumn::asc(at("total"))
                .with_alias(at("sum"))
                .with_alias(path.clone());
            assert_eq!(aliased.unrecordable(), Some(&path), "{name:?}");
        }

        // The path of the entry of a map holds its key whole, even `.` or `..`, which its text reads as a step.
        for key in [".", ".."] {
            let path = at("stats").child_key(key);
            assert_eq!(IndexColumn::asc(path.clone()).unrecordable(), Some(&path), "{key:?}");
        }

        // The first such path is reported: the column's own, then its aliases in order.
        let column = IndexColumn::asc(at("a/b")).with_alias(at("c]"));
        assert_eq!(column.unrecordable(), Some(&at("a/b")));
    }

    #[test]
    fn a_column_never_reads_an_alias_where_a_path_before_it_always_ends_its_search() {
        let column = |paths: &[&str]| {
            let mut paths = paths.iter().map(|path| VPath::parse(path).unwrap());
            let first = IndexColumn::asc(paths.next().unwrap());

            paths.fold(first, IndexColumn::with_alias)
        };

        // The path of the column, then its aliases, of which each is read in some value.
        for paths in [
            &["total"][..],
            &["total", "sum", "amount"],
            &["stats/sum", "stats", ""],
            &["tags[2]", "tags[1]", "tags[0]", "tags"],
            &["tags[0]/x", "tags[1]/x"],
        ] {
            assert_eq!(column(paths).unread_alias(), None, "{paths:?}");
        }

        // The first alias never read is reported, after the first path that keeps the column from it:
        // its own, or an earlier alias, whatever other aliases stand between the two.
        for (paths, before, alias) in [
            (&["total", "total"][..], "total", "total"),
            (&["total", "sum", "total"], "total", "total"),
            (&["total", "sum", "amount", "sum"], "sum", "sum"),
            (&["stats", "total", "stats/sum", "total"], "stats", "stats/sum"),
            (&["total", "stats", "stats/sum"], "stats", "stats/sum"),
            (&["", "total"], "", "total"),
            (&["total", "", "sum", "sum"], "", "sum"),
            (&["tags[0]", "tags[1]"], "tags[0]", "tags[1]"),
            (&["tags[1]", "tags[0]", "tags[2]/x"], "tags[1]", "tags[2]/x"),
        ] {
            let expected = (&VPath::parse(before).unwrap(), &VPath::parse(alias).unwrap());
            assert_eq!(column(paths).unread_alias(), Some(expected), "{paths:?}");
        }
    }

    #[test]
    fn an_unknown_direction_is_corrupt_whether_flagged_or_not() {
        for byte in [2, 2 | ALIASED] {
            let mut buf = encoded(&IndexColumn::asc(at("age")));
            *buf.last_mut().unwrap() = byte;

            assert_matches!(IndexColumn::decode(&mut Reader::new(&buf)), Err(AdbError::Corrupt(_)));
        }
    }
}
