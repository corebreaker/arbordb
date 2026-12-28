//! The validation of an [`IndexDef`], which the registry runs before it registers one.
//!
//! Every check of a definition runs from [`IndexDef::validate`], whoever built the definition:
//! the caller, a type that derives its indexes, or an [`AIndexed`](crate::index::AIndexed) impl written by hand.
//! An index that an earlier release registered is never validated:
//! its table maintains it as it is, until it is deleted.

use super::{IndexColumn, IndexDef};
use crate::{
    error::{AdbError, AdbResult},
    index::Pattern,
};

impl IndexDef {
    /// Refuses a definition that no table may register, whatever it holds:
    /// one whose pattern can select no value, then one with no column,
    /// then one that the registry could not record, so as to read it back as itself,
    /// then one with two columns at one path, then one with an alias that its column would never read.
    /// Its name is any text: a table compares it whole, and never reads it as a path.
    pub(crate) fn validate(&self) -> AdbResult<()> {
        self.check_pattern()?;
        self.check_has_columns()?;
        self.check_recordable()?;
        self.check_distinct_columns()?;

        self.check_aliases()
    }

    /// Refuses a definition whose pattern can select no value, with [`InvalidPath`](AdbError::InvalidPath):
    /// the empty pattern, which selects the root of the table alone, a directory, where no value is ever stored,
    /// or one with a segment `.` or `..`, which an access path takes for a step ([`Pattern::step`]),
    /// besides one with an empty segment, which [`Pattern::parse`] refuses.
    /// The index would find no value, and a unique one would refuse none.
    /// It is most likely a slip: `*` left out, or a path that its text resolves, as a pattern does not.
    fn check_pattern(&self) -> AdbResult<()> {
        let pattern = Pattern::parse(self.pattern())?;

        if pattern.depth() == 0 {
            return Err(AdbError::InvalidPath(format!(
                "index '{}' has an empty pattern, which selects the root of the table alone, \
                 where no value is ever stored: '*' selects each of its children",
                self.name(),
            )));
        }

        let Some(step) = pattern.step() else {
            return Ok(());
        };

        Err(AdbError::InvalidPath(format!(
            "index '{}' has the pattern '{}', which selects no value: \
             its segment '{step}' is a step of a path, which no path holds as a name",
            self.name(),
            self.pattern(),
        )))
    }

    /// Refuses a definition with no column, with [`SchemaMismatch`](AdbError::SchemaMismatch).
    /// The index would key every entity of its pattern by no value: it would order none of them,
    /// a query could give it no value, and a unique one would admit a single entity, whatever its value,
    /// refusing every other one as a duplicate.
    /// It is most likely a slip: a list of columns that a filter left empty, say.
    fn check_has_columns(&self) -> AdbResult<()> {
        if !self.columns().is_empty() {
            return Ok(());
        }

        Err(AdbError::SchemaMismatch(format!(
            "index '{}' has no column: it would key every entity by no value, ordering none of them, \
             and a unique one would admit a single entity, whatever its value",
            self.name(),
        )))
    }

    /// Refuses a definition that the registry cannot record, with [`InvalidPath`](AdbError::InvalidPath):
    /// one with a column whose path, or an alias, would not read back as itself from the text it is recorded as
    /// (see [`IndexColumn`]), so that a definition reads back from the registry as the one registered.
    fn check_recordable(&self) -> AdbResult<()> {
        let Some(path) = self.columns().iter().find_map(IndexColumn::unrecordable) else {
            return Ok(());
        };

        Err(AdbError::InvalidPath(format!(
            "index '{}' has a column that reads {:?}, which does not read back as itself from its text '{path}': \
             the registry records a path as its text, which carries no empty name, nor one holding a '/', '[' or ']', \
             nor the name '.' or '..'",
            self.name(),
            path.segments(),
        )))
    }

    /// Refuses a definition with two columns at one path, whatever their directions and aliases,
    /// with [`SchemaMismatch`](AdbError::SchemaMismatch).
    /// Wherever a vnode stands at that path, the entries that the later column compares already share the value there,
    /// which the earlier one compares: it would order nothing, and only key each entry by that value again.
    /// It is most likely a slip, for a column at another path, which the index would then lack.
    fn check_distinct_columns(&self) -> AdbResult<()> {
        let repeated = self.columns().iter().enumerate().find_map(|(position, column)| {
            let path = column.path();

            self.columns()[..position]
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
            self.name(),
        )))
    }

    /// Refuses a definition with an alias that its column would never read ([`IndexColumn::unread_alias`]),
    /// with [`SchemaMismatch`](AdbError::SchemaMismatch).
    /// The column would read as it does without it, though the registry would record it,
    /// and make the database require a feature that ArborDb 1.0.0 lacks.
    /// It is most likely a slip, for an alias at another path, whose values the index would then hold under `Null`.
    fn check_aliases(&self) -> AdbResult<()> {
        let unread = self.columns().iter().find_map(|column| {
            column
                .unread_alias()
                .map(|(before, alias)| (column.path(), before, alias))
        });

        let Some((path, before, alias)) = unread else {
            return Ok(());
        };

        Err(AdbError::SchemaMismatch(format!(
            "index '{}' would never read the alias '{alias}' of its column at '{path}': \
             the column reads '{before}' before it, where a vnode stands wherever one stands at the alias",
            self.name(),
        )))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::path::VPath;

    use std::assert_matches;

    fn at(name: &str) -> VPath {
        VPath::root().child_name(name)
    }

    /// An index over the users, unique or not, with the given `columns`.
    fn over_users(name: &str, columns: Vec<IndexColumn>, unique: bool) -> IndexDef {
        IndexDef::new(String::from(name), String::from("users/*"), columns, unique)
    }

    /// An index over the values that `pattern` selects, by their email.
    fn over(name: &str, pattern: &str) -> IndexDef {
        let columns = vec![IndexColumn::asc(at("email"))];

        IndexDef::new(String::from(name), String::from(pattern), columns, false)
    }

    #[test]
    fn a_definition_whose_pattern_can_select_no_value_is_refused() {
        // A name that merely holds a dot or a bracket, or looks like a wildcard, may be that of an a-node.
        for pattern in ["*", "users/*", "users/bob", ".hidden/*", "...", "t[0]", "a*", "**"] {
            assert!(over("by_email", pattern).validate().is_ok(), "'{pattern}'");
        }

        // Refused with `InvalidPath`, whose text begins with `invalid path`, naming the index.
        for pattern in ["", "/"] {
            assert_eq!(
                over("by_email", pattern).validate().unwrap_err().to_string(),
                "invalid path: index 'by_email' has an empty pattern, which selects the root of the table alone, \
                 where no value is ever stored: '*' selects each of its children"
            );
        }

        for (pattern, step) in [
            (".", "."),
            ("./users/*", "."),
            ("staff/../users/*", ".."),
            ("*/..", ".."),
        ] {
            assert_eq!(
                over("by_email", pattern).validate().unwrap_err().to_string(),
                format!(
                    "invalid path: index 'by_email' has the pattern '{pattern}', which selects no value: \
                     its segment '{step}' is a step of a path, which no path holds as a name"
                )
            );
        }

        // An empty segment is refused where the pattern is parsed, even after the `/` that a pattern may start with.
        for pattern in ["//", "//users", "users/", "users//bob"] {
            assert_eq!(
                over("by_email", pattern).validate().unwrap_err().to_string(),
                format!("invalid path: empty segment in index pattern '{pattern}'")
            );
        }
    }

    #[test]
    fn the_name_of_a_definition_is_any_text() {
        for name in ["", " ", "*", ".", "..", "a/b", "/", "t[0]", "$index", "by email"] {
            assert!(over(name, "users/*").validate().is_ok(), "{name:?}");
        }
    }

    #[test]
    fn a_definition_with_no_column_is_refused_unique_or_not() {
        for unique in [false, true] {
            // A single column is enough.
            let by_email = over_users("by_email", vec![IndexColumn::asc(at("email"))], unique);
            assert!(by_email.validate().is_ok());

            // Refused with `SchemaMismatch`, whose text begins with `schema mismatch`, naming the index.
            assert_eq!(
                over_users("by_nothing", Vec::new(), unique)
                    .validate()
                    .unwrap_err()
                    .to_string(),
                "schema mismatch: index 'by_nothing' has no column: it would key every entity by no value, \
                 ordering none of them, and a unique one would admit a single entity, whatever its value"
            );
        }
    }

    #[test]
    fn a_definition_is_recordable_unless_a_column_reads_a_path_that_does_not_read_back_from_its_text() {
        let city = || IndexColumn::desc(at("city"));
        let recordable = over_users(
            "by_total",
            vec![city(), IndexColumn::asc(at("total")).with_alias(at("sum"))],
            false,
        );
        assert!(recordable.validate().is_ok());

        let slashed = over_users(
            "by_total",
            vec![city(), IndexColumn::asc(at("total")).with_alias(at("sum/x"))],
            false,
        );

        // Refused with `InvalidPath`, whose text begins with `invalid path`.
        assert_eq!(
            slashed.validate().unwrap_err().to_string(),
            "invalid path: index 'by_total' has a column that reads [Name(\"sum/x\")], which does not read back as \
             itself from its text 'sum/x': the registry records a path as its text, \
             which carries no empty name, nor one holding a '/', '[' or ']', nor the name '.' or '..'"
        );
    }

    #[test]
    fn a_definition_with_two_columns_at_one_path_is_refused_whatever_their_directions_and_aliases() {
        let by_twice = |columns| over_users("by_twice", columns, true);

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
            assert!(by_twice(columns.clone()).validate().is_ok(), "{columns:?}");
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
            let refused = by_twice(columns).validate().unwrap_err();
            assert_matches!(refused, AdbError::SchemaMismatch(_));
        }

        // Refused with `SchemaMismatch`, whose text begins with `schema mismatch`, naming the index and the path.
        let columns = vec![IndexColumn::asc(at("email")), IndexColumn::desc(at("email"))];
        assert_eq!(
            by_twice(columns).validate().unwrap_err().to_string(),
            "schema mismatch: index 'by_twice' reads the path 'email' in two columns: wherever a vnode stands there, \
             the later one would order nothing, and only key each entry by its value again"
        );
    }

    #[test]
    fn a_definition_with_an_alias_that_its_column_would_never_read_is_refused() {
        // An index on the city, then on the value at `path`, else at one of `aliases`.
        let by_total = |path: &str, aliases: &[&str]| {
            let at = |path: &str| VPath::parse(path).unwrap();
            let total = aliases
                .iter()
                .map(|alias| at(alias))
                .fold(IndexColumn::asc(at(path)), IndexColumn::with_alias);

            over_users("by_total", vec![IndexColumn::desc(at("city")), total], false)
        };

        // An alias that the column reads in some value passes, the path of another column included.
        for (path, aliases) in [
            ("total", &["sum", "city"][..]),
            ("stats/sum", &["stats"]),
            ("tags[1]", &["tags[0]"]),
        ] {
            assert!(by_total(path, aliases).validate().is_ok(), "'{path}', else {aliases:?}");
        }

        // Refused with `SchemaMismatch`, whose text begins with `schema mismatch`, naming the index, the column,
        // the alias, and the path that keeps the column from it: its own, or an alias before it.
        for (aliases, before, alias) in [
            (&["total"][..], "total", "total"),
            (&["sum", "sum"], "sum", "sum"),
            (&["stats", "stats/sum"], "stats", "stats/sum"),
            (&["tags[0]", "tags[1]/x"], "tags[0]", "tags[1]/x"),
        ] {
            assert_eq!(
                by_total("total", aliases).validate().unwrap_err().to_string(),
                format!(
                    "schema mismatch: index 'by_total' would never read the alias '{alias}' of its column at 'total': \
                     the column reads '{before}' before it, where a vnode stands wherever one stands at the alias"
                )
            );
        }
    }
}
