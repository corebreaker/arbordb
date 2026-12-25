//! Error and result types for the public API.

use crate::path::{APath, VPath};
use std::error::Error;

/// Result type used throughout the public API.
pub type AdbResult<T> = Result<T, AdbError>;

/// Errors returned by ArborDb.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum AdbError {
    /// An error originating from the underlying storage engine.
    ///
    /// The concrete engine type is intentionally kept private so that the
    /// storage backend remains an implementation detail.
    #[error("storage engine error: {0}")]
    Engine(#[source] Box<dyn Error + Send + Sync + 'static>),

    /// A path string could not be parsed into an [`APath`] or [`VPath`],
    /// or an index has a pattern that can select no value, or a column at a path that its text cannot carry.
    #[error("invalid path: {0}")]
    InvalidPath(String),

    /// A table name was rejected (empty or reserved).
    #[error("invalid table name: {0}")]
    InvalidTableName(String),

    /// No value is stored at the requested access path.
    #[error("value not found: {0}")]
    ValueNotFound(APath),

    /// No vnode exists at the requested path inside a value.
    #[error("path not found: {0}")]
    PathNotFound(VPath),

    /// The vnode at a path was not of the kind the operation required.
    #[error("unexpected vnode at '{path}': expected {expected}, found {found}")]
    UnexpectedNode {
        /// The path that was being accessed.
        path:     VPath,
        /// The vnode kind the operation required.
        expected: &'static str,
        /// The vnode kind actually stored.
        found:    &'static str,
    },

    /// A store wrote twice at one vnode of the value it builds, so that it would keep only one of the two writes:
    /// two fields stored at the same name, say, one of them by a type written by hand flattened beside the other,
    /// whose names the derive does not know, as it knows those of a derived struct.
    #[error("vnode '{0}' is written twice: a value stores one vnode at each path")]
    NodeWrittenTwice(VPath),

    /// A byte slice or string could not be converted into a valid [`AKey`](crate::AKey).
    #[error("invalid key: {0}")]
    BadKey(String),

    /// A scalar could not be read as the requested Rust type.
    #[error("type mismatch: expected {expected}, found {found}")]
    TypeMismatch {
        /// The Rust type the caller asked for.
        expected: &'static str,
        /// The scalar variant actually stored.
        found:    &'static str,
    },

    /// A list index referenced a position past the end of the list.
    #[error("list index out of range at '{path}': {index} (length {len})")]
    IndexOutOfRange {
        /// The list-element path that was rejected.
        path:  VPath,
        /// The requested index.
        index: u64,
        /// The current list length.
        len:   u64,
    },

    /// Stored bytes could not be decoded (corruption or format skew):
    /// a read ends with this error, never with the process, whatever the bytes that the entries of a file hold.
    /// So does a read of what an earlier release stored, and this one no longer takes:
    /// a value past a depth of 128 steps (see [`Value`](crate::Value)), or a date or a time that ArborDb 1.0 held
    /// and [`Scalar`](crate::data::Scalar) does not, as one of a year past 9999, or a leap second.
    #[error("corrupted data: {0}")]
    Corrupt(String),

    /// A unique index constraint was violated: two entities share a column tuple
    /// that holds no `Null`, or any tuple when the index's `Null`s are not distinct.
    #[error("unique index '{index}' violated")]
    UniqueViolation {
        /// The name of the violated index.
        index: String,
    },

    /// A query referenced an index that is not registered on the table.
    #[error("index not found: {index}")]
    IndexNotFound {
        /// The index name that was requested.
        index: String,
    },

    /// An index query supplied the wrong number of column values.
    #[error("index '{index}' takes {expected} column value(s), got {got}")]
    IndexArity {
        /// The index being queried.
        index:    String,
        /// The number of columns the index has.
        expected: usize,
        /// The number of values supplied.
        got:      usize,
    },

    /// The on-disk format/schema does not match this build,
    /// or an index clashes with another one of its name: one registered on the table, or one that its type declares,
    /// or an index has no column, or two of its columns clash, at one path,
    /// or one of them has an alias that it would never read.
    #[error("schema mismatch: {0}")]
    SchemaMismatch(String),

    /// A data access cannot be fulfilled: a store of a value nested deeper than a read goes, for instance
    /// (see [`Value`](crate::Value)).
    #[error("impossible access: {0}")]
    CannotAccess(String),

    /// A `try_from` conversion (`#[arbor(try_from = ...)]`) rejected a loaded value.
    #[error("conversion failed: {0}")]
    Conversion(String),

    /// The database file is access-controlled (it requires the `permissions`
    /// feature), but this build was compiled without that feature.
    #[error("this database is protected and requires the permissions feature to open")]
    DatabaseProtected,

    /// The database file requires an on-disk feature this build lacks: an optional
    /// cargo feature it was built without, or a format extension of a later release.
    #[error("this database requires the '{feature}' feature, which this build lacks")]
    FeatureRequired {
        /// The name the file records for the feature: a cargo feature, or a format
        /// extension such as `unique-nulls-distinct`.
        feature: String,
    },

    /// Authentication failed: the user is unknown or the password is wrong. The
    /// two cases are deliberately indistinguishable.
    #[error("authentication failed")]
    AuthenticationFailed,

    /// The authenticated principal lacks a right required for the operation.
    #[error("permission denied: {0}")]
    PermissionDenied(String),

    /// An authenticated operation was attempted on a database that has no
    /// permission system (it was created without the `permissions` feature).
    #[error("this database has no permission system")]
    NoPermissions,

    /// A reserved (`$`-prefixed) table's contents failed their integrity check —
    /// evidence of tampering or corruption outside the library.
    #[error("integrity check failed: {0}")]
    Tampered(String),

    /// An operation targeted a frozen principal (such as moving the `guest` user
    /// into a group), which is immutable by design.
    #[error("'{0}' is frozen and cannot be modified")]
    Frozen(String),

    /// A Serde `Serialize` or `Deserialize` failed while mapping to or from ArborDb's
    /// value codec (for `store_serde_value` / `load_serde_value`).
    #[cfg(feature = "serde")]
    #[error("serde error: {0}")]
    Serde(String),
}

impl AdbError {
    /// Wraps a storage-engine error, keeping its source chain but hiding the
    /// concrete type from the public API.
    pub(crate) fn engine<E>(error: E) -> Self
    where
        E: Error + Send + Sync + 'static, {
        AdbError::Engine(Box::new(error))
    }
}

#[cfg(feature = "serde")]
impl serde::ser::Error for AdbError {
    fn custom<T: std::fmt::Display>(msg: T) -> Self {
        AdbError::Serde(msg.to_string())
    }
}

#[cfg(feature = "serde")]
impl serde::de::Error for AdbError {
    fn custom<T: std::fmt::Display>(msg: T) -> Self {
        AdbError::Serde(msg.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::assert_matches;

    #[test]
    fn engine_wraps_a_source_error_opaquely() {
        let err = AdbError::engine(std::io::Error::other("boom"));

        assert_matches!(err, AdbError::Engine(_));
        assert!(err.to_string().contains("storage engine error"));
    }
}
