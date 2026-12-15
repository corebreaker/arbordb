//! [`IndexDef`] — the full description of a secondary index (name, entity pattern,
//! sort columns, uniqueness) together with its registry encoding and the
//! order-preserving column-key encoding shared by write-time maintenance and queries.

use super::{Direction, IndexColumn, Nulls, misc::read_string};
use crate::{
    codec::{self, Reader},
    data::Scalar,
    error::{AdbError, AdbResult},
    index::ordered,
};

/// The registry byte recording whether an index is unique and, if so, how it
/// compares `Null`s. ArborDb 1.0.0 wrote `UNIQUE` for every unique index, which
/// now treats `Null`s as distinct. It would read `UNIQUE_NULLS_NOT_DISTINCT` as
/// plain unique too, and write it back as `UNIQUE` whenever it rewrote the registry,
/// so registering such an index makes the database require a feature 1.0.0 lacks
/// (see [`requirement`](crate::index::requirement)).
mod uniqueness {
    /// A non-unique index.
    pub(super) const NOT_UNIQUE: u8 = 0;
    /// A unique index whose `Null`s are distinct.
    pub(super) const UNIQUE: u8 = 1;
    /// A unique index whose `Null`s are not distinct.
    pub(super) const UNIQUE_NULLS_NOT_DISTINCT: u8 = 2;
}

/// A secondary index definition.
///
/// `pattern` is a path pattern selecting which nodes are indexed *entities*:
/// a slash-separated access path where `*` matches any single child and every other segment matches literally
/// (e.g. `users/*` indexes every direct child of `users`; the empty string `""` indexes the table root).
/// `columns` form the sort key, in priority order: each reads the value at a [`VPath`](crate::path::VPath)
/// relative to a matched entity, else at the first of its aliases where a vnode stands (see [`IndexColumn`]).
/// Each reads a path of its own: a table refuses to create an index with two columns at one path,
/// whatever their directions and aliases ([`SchemaMismatch`](AdbError::SchemaMismatch)),
/// since, wherever a vnode stands there, the later one would order nothing, and only key each entry by its value again.
/// A table refuses as well an index with no column, which would key every entity by no value:
/// it would order none of them, and a unique one would admit a single entity, whatever its value.
/// A `unique` index rejects a second entity that produces the same column tuple.
///
/// A column that finds no vnode, at its path nor at any of its aliases, or that finds a `Null` leaf
/// (as `None` is stored) or no leaf at all, reads as [`Scalar::Null`].
/// By default a unique index treats `Null`s as distinct, as SQL does:
/// a tuple holding a `Null` in any column never collides, so any number of entities may leave a unique column unset,
/// and a unique index can be created over values stored before its column existed.
/// Those entities are still indexed, under `Null` — which sorts first in an ascending column,
/// last in a descending one — so a query for `Scalar::Null` finds them.
/// With [`Nulls::NotDistinct`] (see [`with_nulls`](Self::with_nulls)),
/// a tuple holding a `Null` collides like any other instead.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct IndexDef {
    /// The index name (unique per table).
    name:    String,
    /// The path pattern selecting indexed entities.
    pattern: String,
    /// The sort-key columns, in priority order.
    columns: Vec<IndexColumn>,
    /// Whether the column tuple must be unique across entities.
    unique:  bool,
    /// How a unique index compares tuples holding a `Null` (always
    /// [`Nulls::Distinct`] for a non-unique index).
    nulls:   Nulls,
}

impl IndexDef {
    /// Assembles a definition from its `name`, entity `pattern`, sort `columns`,
    /// and uniqueness flag. A unique index treats `Null`s as distinct unless
    /// [`with_nulls`](Self::with_nulls) says otherwise.
    pub fn new(name: String, pattern: String, columns: Vec<IndexColumn>, unique: bool) -> Self {
        Self {
            name,
            pattern,
            columns,
            unique,
            nulls: Nulls::Distinct,
        }
    }

    /// Sets how a unique index compares column tuples holding a `Null`, returned
    /// for chaining: `IndexDef::new(name, pattern, columns, true)
    /// .with_nulls(Nulls::NotDistinct)`. The default is [`Nulls::Distinct`]. A
    /// non-unique index never compares tuples, so this has no effect on one. Either
    /// setting can make a database that ArborDb 1.0.0 refuses to open (see
    /// [`Nulls`]).
    pub fn with_nulls(self, nulls: Nulls) -> Self {
        Self {
            nulls: if self.unique { nulls } else { Nulls::Distinct },
            ..self
        }
    }

    /// Refuses a definition with no column, with [`SchemaMismatch`](AdbError::SchemaMismatch).
    /// The index would key every entity of its pattern by no value: it would order none of them,
    /// a query could give it no value, and a unique one would admit a single entity, whatever its value,
    /// refusing every other one as a duplicate.
    /// It is most likely a slip: a list of columns that a filter left empty, say.
    pub(crate) fn check_has_columns(&self) -> AdbResult<()> {
        if !self.columns.is_empty() {
            return Ok(());
        }

        Err(AdbError::SchemaMismatch(format!(
            "index '{}' has no column: it would key every entity by no value, ordering none of them, \
             and a unique one would admit a single entity, whatever its value",
            self.name,
        )))
    }

    /// Refuses a definition that the registry cannot record, with [`InvalidPath`](AdbError::InvalidPath):
    /// one with a column whose path, or an alias, would not read back as itself from the text it is recorded as
    /// (see [`IndexColumn`]), so that a definition reads back from the registry as the one registered.
    pub(crate) fn check_recordable(&self) -> AdbResult<()> {
        let Some(path) = self.columns.iter().find_map(IndexColumn::unrecordable) else {
            return Ok(());
        };

        Err(AdbError::InvalidPath(format!(
            "index '{}' has a column that reads {:?}, which does not read back as itself from its text '{path}': \
             the registry records a path as its text, which carries no empty name, nor one holding a '/', '[' or ']', \
             nor the name '.' or '..'",
            self.name,
            path.segments(),
        )))
    }

    /// Refuses a definition with two columns at one path, whatever their directions and aliases,
    /// with [`SchemaMismatch`](AdbError::SchemaMismatch).
    /// Wherever a vnode stands at that path, the entries that the later column compares already share the value there,
    /// which the earlier one compares: it would order nothing, and only key each entry by that value again.
    /// It is most likely a slip, for a column at another path, which the index would then lack.
    pub(crate) fn check_distinct_columns(&self) -> AdbResult<()> {
        let repeated = self.columns.iter().enumerate().find_map(|(position, column)| {
            let path = column.path();

            self.columns[..position]
                .iter()
                .any(|earlier| earlier.path() == path)
                .then_some(path)
        });

        let Some(path) = repeated else {
            return Ok(());
        };

        Err(AdbError::SchemaMismatch(format!(
            "index '{}' reads the path '{path}' in two columns: wherever a vnode stands there, \
             the later one would order nothing, and only key each entry by its value again",
            self.name,
        )))
    }

    /// Appends the registry encoding of this definition to `buf`.
    pub(crate) fn encode(&self, buf: &mut Vec<u8>) {
        codec::put_bytes(buf, self.name.as_bytes());
        codec::put_bytes(buf, self.pattern.as_bytes());
        buf.push(self.uniqueness_byte());
        codec::put_u32(buf, self.columns.len() as u32);

        for column in &self.columns {
            column.encode(buf);
        }
    }

    /// Reads only the **name** of an encoded definition, advancing `r` past the whole record.
    /// The registry's presence check needs the name alone, so this skips the pattern, uniqueness flag and columns
    /// rather than materializing an [`IndexDef`] (notably, it never parses the `VPath` of a column, nor of an alias).
    /// Returns a borrow into `r`'s buffer — no allocation.
    pub(crate) fn decode_name<'a>(r: &mut Reader<'a>) -> AdbResult<&'a str> {
        let name = std::str::from_utf8(r.bytes()?)
            // no-coverage:start — only a corrupted definition holds a name that is not UTF-8
            .map_err(|_| AdbError::Corrupt("invalid utf-8 in index definition".into()))?;
        // no-coverage:stop

        let _pattern = r.bytes()?;
        let _unique = r.u8()?;

        let count = r.u32()?;
        for _ in 0..count {
            IndexColumn::skip(r)?;
        }

        Ok(name)
    }

    /// Decodes a definition written by [`IndexDef::encode`].
    pub(crate) fn decode(r: &mut Reader<'_>) -> AdbResult<Self> {
        let name = read_string(r)?;
        let pattern = read_string(r)?;
        let (unique, nulls) = Self::uniqueness_from_byte(r.u8()?)?;
        let count = r.u32()?;

        let mut columns = Vec::with_capacity(count as usize);
        for _ in 0..count {
            columns.push(IndexColumn::decode(r)?);
        }

        Ok(IndexDef {
            name,
            pattern,
            columns,
            unique,
            nulls,
        })
    }

    /// The registry byte recording this index's uniqueness and `Null` comparison.
    fn uniqueness_byte(&self) -> u8 {
        match (self.unique, self.nulls) {
            (false, _) => uniqueness::NOT_UNIQUE,
            (true, Nulls::Distinct) => uniqueness::UNIQUE,
            (true, Nulls::NotDistinct) => uniqueness::UNIQUE_NULLS_NOT_DISTINCT,
        }
    }

    /// Decodes a byte written by [`uniqueness_byte`](Self::uniqueness_byte) into the
    /// uniqueness flag and `Null` comparison; any other value is corrupt.
    fn uniqueness_from_byte(byte: u8) -> AdbResult<(bool, Nulls)> {
        match byte {
            uniqueness::NOT_UNIQUE => Ok((false, Nulls::Distinct)),
            uniqueness::UNIQUE => Ok((true, Nulls::Distinct)),
            uniqueness::UNIQUE_NULLS_NOT_DISTINCT => Ok((true, Nulls::NotDistinct)),
            other => Err(AdbError::Corrupt(format!("unknown index uniqueness {other}"))),
        }
    }

    /// Encodes `values` (one per column, in column order) into the order-preserving
    /// byte prefix an index key starts with, applying each column's direction.
    /// Shared by write-time maintenance (values read from an entity) and queries
    /// (values supplied by the caller).
    pub(crate) fn encode_columns(&self, values: &[Scalar]) -> Vec<u8> {
        let mut cols = Vec::new();
        for (value, column) in values.iter().zip(&self.columns) {
            ordered::encode_scalar(&mut cols, value, column.direction() == Direction::Desc);
        }

        cols
    }

    /// The index name (unique per table).
    pub fn name(&self) -> &str {
        &self.name
    }

    /// The path pattern selecting indexed entities.
    pub fn pattern(&self) -> &str {
        &self.pattern
    }

    /// The sort-key columns, in priority order.
    pub fn columns(&self) -> &Vec<IndexColumn> {
        &self.columns
    }

    /// Whether the column tuple must be unique across entities; [`nulls`](Self::nulls)
    /// says whether a tuple holding a `Null` takes part.
    pub fn unique(&self) -> bool {
        self.unique
    }

    /// How a unique index compares column tuples holding a `Null` (always
    /// [`Nulls::Distinct`] for a non-unique index).
    pub fn nulls(&self) -> Nulls {
        self.nulls
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::path::VPath;

    fn by_email(unique: bool) -> IndexDef {
        IndexDef::new(
            String::from("by_email"),
            String::from("users/*"),
            vec![IndexColumn::asc(VPath::root().child_name("email"))],
            unique,
        )
    }

    /// The offset of the uniqueness byte in [`by_email`]'s encoding: it follows the
    /// name and the pattern, each a `u32` length then its bytes.
    const UNIQUENESS_AT: usize = 4 + "by_email".len() + 4 + "users/*".len();

    #[test]
    fn encode_decode_round_trips() {
        let def = IndexDef::new(
            String::from("by_city_age"),
            String::from("users/*"),
            vec![
                IndexColumn::asc(VPath::root().child_name("city")),
                IndexColumn::desc(VPath::root().child_name("age")),
            ],
            true,
        );

        let mut buf = Vec::new();
        def.encode(&mut buf);

        assert_eq!(IndexDef::decode(&mut Reader::new(&buf)).unwrap(), def);

        // `decode_name` reads only the name, without materializing the columns.
        assert_eq!(IndexDef::decode_name(&mut Reader::new(&buf)).unwrap(), "by_city_age");
    }

    #[test]
    fn a_definition_whose_columns_have_aliases_round_trips_and_its_name_alone_skips_them() {
        let total = IndexColumn::asc(VPath::root().child_name("total")).with_alias(VPath::root().child_name("sum"));
        let city = IndexColumn::desc(VPath::root().child_name("city"));
        let aliased = IndexDef::new(
            String::from("by_total"),
            String::from("tallies/*"),
            vec![total, city],
            true,
        );

        // A second record follows the first, as in the registry: each read must stop where its record ends.
        let mut buf = Vec::new();
        aliased.encode(&mut buf);
        by_email(false).encode(&mut buf);

        let mut r = Reader::new(&buf);
        assert_eq!(IndexDef::decode(&mut r).unwrap(), aliased);
        assert_eq!(IndexDef::decode(&mut r).unwrap(), by_email(false));

        let mut r = Reader::new(&buf);
        assert_eq!(IndexDef::decode_name(&mut r).unwrap(), "by_total");
        assert_eq!(IndexDef::decode_name(&mut r).unwrap(), "by_email");
    }

    #[test]
    fn the_uniqueness_byte_records_how_nulls_compare() {
        // Byte 1 is what ArborDb 1.0.0 wrote for every unique index: it now reads as
        // `Null`s distinct. Byte 2 records `Null`s not distinct.
        let cases = [
            (by_email(false), false, Nulls::Distinct, 0),
            (by_email(true), true, Nulls::Distinct, 1),
            (
                by_email(true).with_nulls(Nulls::NotDistinct),
                true,
                Nulls::NotDistinct,
                2,
            ),
        ];

        for (def, unique, nulls, byte) in cases {
            assert_eq!((def.unique(), def.nulls()), (unique, nulls));

            let mut buf = Vec::new();
            def.encode(&mut buf);
            assert_eq!(buf[UNIQUENESS_AT], byte);

            assert_eq!(IndexDef::decode(&mut Reader::new(&buf)).unwrap(), def);
            assert_eq!(IndexDef::decode_name(&mut Reader::new(&buf)).unwrap(), "by_email");
        }
    }

    #[test]
    fn an_unknown_uniqueness_byte_is_corrupt() {
        let mut buf = Vec::new();
        by_email(true).encode(&mut buf);
        buf[UNIQUENESS_AT] = 3;

        assert!(matches!(
            IndexDef::decode(&mut Reader::new(&buf)),
            Err(AdbError::Corrupt(_))
        ));
    }

    #[test]
    fn a_definition_with_no_column_is_refused_unique_or_not() {
        let none = |unique| IndexDef::new(String::from("by_nothing"), String::from("users/*"), Vec::new(), unique);

        // A single column is enough.
        for unique in [false, true] {
            assert!(by_email(unique).check_has_columns().is_ok());

            let refused = none(unique).check_has_columns().unwrap_err();
            assert!(matches!(refused, AdbError::SchemaMismatch(_)), "{refused}");
        }

        // Refused with `SchemaMismatch`, whose text begins with `schema mismatch`, naming the index.
        assert_eq!(
            none(true).check_has_columns().unwrap_err().to_string(),
            "schema mismatch: index 'by_nothing' has no column: it would key every entity by no value, \
             ordering none of them, and a unique one would admit a single entity, whatever its value"
        );
    }

    #[test]
    fn a_definition_is_recordable_unless_a_column_reads_a_path_that_does_not_read_back_from_its_text() {
        assert!(by_email(true).check_recordable().is_ok());

        let total = IndexColumn::asc(VPath::root().child_name("total"));
        let slashed = total.clone().with_alias(VPath::root().child_name("sum/x"));
        let def = IndexDef::new(
            String::from("by_total"),
            String::from("tallies/*"),
            vec![IndexColumn::desc(VPath::root().child_name("city")), slashed],
            false,
        );

        // Refused with `InvalidPath`, whose text begins with `invalid path`.
        assert_eq!(
            def.check_recordable().unwrap_err().to_string(),
            "invalid path: index 'by_total' has a column that reads [Name(\"sum/x\")], which does not read back as \
             itself from its text 'sum/x': the registry records a path as its text, \
             which carries no empty name, nor one holding a '/', '[' or ']', nor the name '.' or '..'"
        );
    }

    #[test]
    fn a_definition_with_two_columns_at_one_path_is_refused_whatever_their_directions_and_aliases() {
        let at = |name: &str| VPath::root().child_name(name);
        let def = |columns| IndexDef::new(String::from("by_twice"), String::from("users/*"), columns, true);

        // Columns at paths of their own pass, though they share an alias, or one reads the path of another as an alias.
        let distinct = [
            vec![IndexColumn::asc(at("city")), IndexColumn::desc(at("age"))],
            vec![
                IndexColumn::asc(at("first")).with_alias(at("name")),
                IndexColumn::asc(at("last")).with_alias(at("name")),
            ],
            vec![
                IndexColumn::asc(at("email")),
                IndexColumn::asc(at("mail")).with_alias(at("email")),
            ],
            vec![IndexColumn::asc(VPath::root()), IndexColumn::asc(at("age"))],
        ];

        for columns in distinct {
            assert!(def(columns.clone()).check_distinct_columns().is_ok(), "{columns:?}");
        }

        // Two columns at one path are refused, whatever their directions and aliases, wherever the second one stands.
        let repeated = [
            vec![IndexColumn::asc(at("email")), IndexColumn::desc(at("email"))],
            vec![IndexColumn::desc(at("email")), IndexColumn::desc(at("email"))],
            vec![
                IndexColumn::asc(at("email")),
                IndexColumn::asc(at("email")).with_alias(at("mail")),
            ],
            vec![
                IndexColumn::asc(at("city")),
                IndexColumn::asc(at("age")),
                IndexColumn::desc(at("city")),
            ],
            vec![IndexColumn::asc(VPath::parse("stats/sum").unwrap()); 2],
        ];

        for columns in repeated {
            let refused = def(columns).check_distinct_columns().unwrap_err();
            assert!(matches!(refused, AdbError::SchemaMismatch(_)), "{refused}");
        }

        // Refused with `SchemaMismatch`, whose text begins with `schema mismatch`, naming the index and the path.
        let columns = vec![IndexColumn::asc(at("email")), IndexColumn::desc(at("email"))];
        assert_eq!(
            def(columns).check_distinct_columns().unwrap_err().to_string(),
            "schema mismatch: index 'by_twice' reads the path 'email' in two columns: wherever a vnode stands there, \
             the later one would order nothing, and only key each entry by its value again"
        );
    }

    #[test]
    fn nulls_do_not_apply_to_a_non_unique_index() {
        // A non-unique index never compares tuples: the setting is dropped, so the
        // definition still equals itself once it round-trips through the registry.
        let def = by_email(false).with_nulls(Nulls::NotDistinct);
        assert_eq!(def.nulls(), Nulls::Distinct);
        assert_eq!(def, by_email(false));
    }
}
