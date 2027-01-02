//! Error and result types for the public API.

use std::{error::Error, io, sync::PoisonError};

use crate::{
    index::{IndexReport, SharedKey},
    path::{APath, VPath},
    AKey,
};

/// Result type used throughout the public API.
pub type AdbResult<T> = Result<T, AdbError>;

/// Errors returned by ArborDb.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum AdbError {
    /// An error originating from the underlying storage engine, which no other variant tells:
    /// its refusal of a value of more than 3 GiB, say.
    ///
    /// The concrete engine type is intentionally kept private so that the
    /// storage backend remains an implementation detail.
    #[error("storage engine error: {0}")]
    Engine(#[source] Box<dyn Error + Send + Sync + 'static>),

    /// The database is already open, in this program or in another one:
    /// only handles that [`ArborDb::open`](crate::ArborDb::open) opened read-only share its file.
    ///
    /// It closes once the last of its handles, tables and transactions is dropped: an open may be tried again then.
    /// A program that has it open already clones its handle instead.
    #[error("the database is already open, in this program or in another one")]
    AlreadyOpen,

    /// The system failed an access to the file of the database, or to that of a public key (`PublicKey::read_key`).
    /// The [kind](io::Error::kind) of the error tells what happened, whatever the language of the system:
    /// [`NotFound`](io::ErrorKind::NotFound) where the file is missing, or a directory that leads to it,
    /// [`PermissionDenied`](io::ErrorKind::PermissionDenied) where the system refuses the access,
    /// or [`StorageFull`](io::ErrorKind::StorageFull) where the disk has no room left.
    ///
    /// On a database that is open, such a failure stops it: each later call that needs the file fails
    /// by [`ReopenRequired`](Self::ReopenRequired), whatever room the disk has by then.
    /// Opened again, the database holds every commit that succeeded,
    /// but may lack the last ones made with [`Durability::None`](crate::Durability::None), as after a crash.
    /// The one that failed so may be there too, but never in part.
    #[error("I/O error: {0}")]
    Io(#[source] io::Error),

    /// The file holds no database, but something else, or nothing: an empty file,
    /// of which [`ArborDb::create`](crate::ArborDb::create) alone makes a database. It is left as it is.
    ///
    /// A database whose very first bytes are damaged is taken for such a file.
    #[error("the file holds no database")]
    NotADatabase,

    /// An earlier failure stopped the database: an access to its file failed ([`Io`](Self::Io)),
    /// or a call panicked in the middle of a change. The same call would fail again, however often it is made.
    ///
    /// Drop every handle, table and transaction of the database, then open it again.
    #[error("an earlier failure stopped the database, which must be closed, then opened again")]
    ReopenRequired,

    /// The program that had the database open stopped before it closed it, so that the file must be repaired,
    /// and the system refuses to let this process write it.
    ///
    /// Any open by a process that may write the file repairs it, and loses no commit that had reached the disk.
    #[error("the database was not closed, and only a process that may write its file can repair it")]
    RepairRequired,

    /// A path string could not be parsed into an [`APath`] or [`VPath`],
    /// or an index has a pattern that can select no value, or a column at a path that its text cannot carry.
    #[error("invalid path: {0}")]
    InvalidPath(String),

    /// A table name was rejected (empty or reserved).
    #[error("invalid table name: {0}")]
    InvalidTableName(String),

    /// No table has the name that a [rename](crate::ArborDb::rename_table) gives,
    /// or the table that a [`Table`](crate::Table) led to was [deleted](crate::ArborDb::delete_table):
    /// each call of that handle then fails so, and none brings the table back.
    /// Open the name again for a handle on the table that has it now, or on one to create.
    #[error("table not found: {table}")]
    TableNotFound {
        /// The name of the table, or the last that it had where it was deleted.
        table: String,
    },

    /// A [rename](crate::ArborDb::rename_table) gives a table the name of another one, or its own.
    #[error("a table named '{table}' already exists")]
    TableExists {
        /// The name that is taken.
        table: String,
    },

    /// No value is stored at the requested access path.
    #[error("value not found: {0}")]
    ValueNotFound(APath),

    /// No file nor directory has the requested key: it was removed, or the key is one of another table.
    /// A [rooted view](crate::txn::RootedRead) finds none either for the key of what stands out of it.
    ///
    /// A read that may answer that it finds nothing, as a `load` does, never fails so.
    #[error("not found: {0}")]
    KeyNotFound(AKey),

    /// A [link](crate::FKey) leads to nothing, where a transaction [follows](crate::txn::ReadTxn::follow) it,
    /// or where a read by it needs something there, as an `ls` or an export does:
    /// the value was removed, or its table was deleted.
    /// A [rooted view](crate::txn::RootedRead) finds nothing either by a link to what stands out of it.
    ///
    /// Nothing tells so before: a value is removed whatever links lead to it,
    /// and the one that holds such a link is stored as any other.
    /// A read that may answer that it finds nothing, as a `load` does, never fails so.
    #[error("linked value not found: {key}{}", place_of_linked(.table.as_deref()))]
    LinkedValueNotFound {
        /// The name of the table that the link leads to, in the version of the database that the transaction reads:
        /// `None` where that version has no such table.
        table: Option<String>,
        /// The key of the value there.
        key:   AKey,
    },

    /// No vnode exists at the requested path inside a value: an object lacks that field, say, or a list is too short.
    ///
    /// Where a vnode of another kind stands in place of the container that should hold it,
    /// as a leaf in place of a struct, a `load` or an accessor tells of that vnode instead
    /// ([`UnexpectedNode`](Self::UnexpectedNode)).
    #[error("path not found: {0}")]
    PathNotFound(VPath),

    /// The vnode at a path was not of the kind the operation required: a list is read where a leaf stands, say,
    /// or a field of a struct, which only an object holds.
    ///
    /// A type that tells how many elements its list holds, as a tuple does, finds so the first one past them,
    /// in place of the end of the list.
    ///
    /// The value is sound, and of another type than the one asked for,
    /// as where the type of a field changed from one version of an application to the next.
    #[error("unexpected vnode at '{path}': expected {expected}, found {found}")]
    UnexpectedNode {
        /// The path of that vnode: the one that was being accessed, or one on the way there.
        path:     VPath,
        /// The vnode kind the operation required, or the end of the list.
        expected: &'static str,
        /// The vnode kind actually stored.
        found:    &'static str,
    },

    /// A store wrote twice at one vnode of the value it builds, so that it would keep only one of the two writes:
    /// two fields stored at the same name, say, one of them by a type written by hand flattened beside the other,
    /// whose names the derive does not know, as it knows those of a derived struct,
    /// or two keys of a map to which an [`AMapKey`](crate::data::AMapKey) written by hand gives one name.
    #[error("vnode '{0}' is written twice: a value stores one vnode at each path")]
    NodeWrittenTwice(VPath),

    /// A value to store holds a [`Path`](std::path::Path) that is not UTF-8, and so has no text to store.
    /// Nothing is written. The place told is that of the path in the value.
    #[error("the path at '{0}' is not UTF-8: a value stores the text of a path")]
    NotUtf8(VPath),

    /// A byte slice or string could not be converted into a valid [`AKey`], or a string into an [`FKey`](crate::FKey).
    #[error("invalid key: {0}")]
    BadKey(String),

    /// A scalar could not be read as the requested Rust type,
    /// or an index query gives a column a [range](crate::txn::IndexQuery::range) that goes from one type to another.
    #[error("type mismatch: expected {expected}, found {found}")]
    TypeMismatch {
        /// The Rust type the caller asked for, or that of the lower bound of the range.
        expected: &'static str,
        /// The scalar variant actually stored, or that of the upper bound of the range.
        found:    &'static str,
    },

    /// A map holds an entry whose name is that of none of its keys: `abc`, where they are integers, say,
    /// or `07`, since the entry of the key 7 stands at `7` ([`AMapKey`](crate::data::AMapKey)).
    /// The path is that of the entry.
    ///
    /// The value is sound, and of another type than the one asked for,
    /// as where the type of the keys changed from one version of an application to the next.
    #[error("unexpected key of a map at '{0}'")]
    UnexpectedKey(VPath),

    /// No variant of an enum takes the value that a `load` found.
    ///
    /// The value is sound, and of another type than the enum,
    /// as where a later version of the application stored it as a variant that this one lacks.
    #[error("no variant takes the value at '{path}'{}", tag_and_expecting(.tag.as_deref(), *.expecting))]
    VariantNotFound {
        /// The path of the value that the enum was loaded from.
        path:      VPath,
        /// The tag that the value holds, which is that of no variant:
        /// `None` where the enum is untagged, or where the value, an empty object, holds none.
        tag:       Option<String>,
        /// What the enum says that it takes (`#[arbor(expecting = "...")]`), if it does.
        expecting: Option<&'static str>,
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

    /// A vnode stands, or would stand, deeper in its value than the database takes one:
    /// more than `max_depth` steps below the root ([`ArborDbBuilder::max_depth`](crate::ArborDbBuilder::max_depth)).
    ///
    /// A store of such a value is refused, and writes nothing.
    /// A read finds one that was stored where the limit was higher, or by ArborDb 1.0, which had none.
    /// The value is sound: a read that stays within the limit passes, as that of a single field,
    /// and the value is copied, moved and removed as any other.
    /// A `load`, or a write that rewrites it, needs the whole of it, and a database opened with a higher limit.
    #[error("nested too deep: a vnode stands more than {max_depth} steps below the root of its value")]
    TooDeep {
        /// How many steps below the root of its value a vnode stands at most in the database.
        max_depth: u32,
    },

    /// Stored bytes could not be decoded (corruption or format skew):
    /// a read ends with this error, never with the process, whatever the bytes that the entries of a file hold.
    /// So does a read of a date or a time that ArborDb 1.0 held and [`Scalar`](crate::data::Scalar) does not,
    /// as one of a year past 9999, or a leap second.
    ///
    /// The same goes for the pages in which the storage engine keeps the entries, and for a file that was cut short,
    /// which the open tells. But no error tells of a damaged page on which the engine panics, or ends the process,
    /// nor of one of the last commit where a program stopped with the database open:
    /// the repair takes that commit for an interrupted one, and goes back to the one before.
    ///
    /// A sound value fails by another error: one of another type than the one that it is loaded as,
    /// by [`UnexpectedNode`](Self::UnexpectedNode), [`PathNotFound`](Self::PathNotFound),
    /// [`TypeMismatch`](Self::TypeMismatch), [`UnexpectedKey`](Self::UnexpectedKey)
    /// or [`VariantNotFound`](Self::VariantNotFound),
    /// and one nested deeper than the database takes, by [`TooDeep`](Self::TooDeep).
    #[error("corrupted data: {0}")]
    Corrupt(String),

    /// A unique index constraint was violated: two entities share a column tuple
    /// that holds no `Null`, or any tuple when the index's `Null`s are not distinct.
    #[error("unique index '{index}' violated")]
    UniqueViolation {
        /// The name of the violated index.
        index: String,
    },

    /// [`Table::repair_index`](crate::Table::repair_index) refused a unique index, and changed nothing:
    /// several entities hold one of its keys, which it can give to one of them alone.
    ///
    /// The report names the entities that hold each such key ([`IndexReport::shared`]), beside every other finding.
    /// Change these entities, or remove them, until one alone holds each key, then repair the index again.
    #[error("unique index '{}' cannot be repaired{}", .report.index(), holders_of_one_key(.report))]
    SharedKeys {
        /// What the check of the index found.
        report: Box<IndexReport>,
    },

    /// A call named an index that is not registered on the table: a query, a check or a repair.
    #[error("index not found: {index}")]
    IndexNotFound {
        /// The index name that was requested.
        index: String,
    },

    /// An index query matches more columns than the index has: one by each [value](crate::txn::IndexQuery::prefixed)
    /// that it gives, and one more by its [range](crate::txn::IndexQuery::range), where it has one.
    #[error("index '{index}' takes {expected} column value(s), got {got}")]
    IndexArity {
        /// The index being queried.
        index:    String,
        /// The number of columns the index has.
        expected: usize,
        /// The number of columns that the query matches.
        got:      usize,
    },

    /// The on-disk format/schema, or the version of the format of the storage engine, does not match this build,
    /// or a platform of 32 bits opens a database that one of 64 bits created ([`ArborDb::open`](crate::ArborDb::open)),
    /// or an index clashes with another one of its name: one registered on the table, or one that its type declares,
    /// or an index has no column, or two of its columns clash, at one path,
    /// or one of them has an alias that it would never read.
    #[error("schema mismatch: {0}")]
    SchemaMismatch(String),

    /// [`ArborDb::compact`](crate::ArborDb::compact) needs the database to itself, and a transaction is open:
    /// a snapshot or a write, whichever handle of the database began it. Nothing changed.
    ///
    /// The call waits for no transaction to end: make it again once each of them is dropped, or committed.
    #[error("a transaction is in progress, where the call needs the database to itself")]
    TransactionInProgress,

    /// A data access cannot be fulfilled: a directory is read as a file, for instance,
    /// or a `load` leads back to its own type, and would never end.
    #[error("impossible access: {0}")]
    CannotAccess(String),

    /// What was loaded converts to no value of the type asked for: its conversion rejects it
    /// (`#[arbor(try_from = ...)]`), or the platform has none for it,
    /// as no [`SystemTime`](std::time::SystemTime) for a time before the year 1601 on Windows,
    /// or no `usize` on 32 bits for an integer that takes more of them.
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

    /// The error of a call that needs a lock which a panic left poisoned, as one within a commit:
    /// what the lock guards may be changed by halves, until the database is opened again.
    // Each look-up in a cache takes a lock: the release of a poisoned one stays out of its way.
    #[cold]
    #[inline(never)]
    pub(crate) fn poisoned<T>(_: PoisonError<T>) -> Self {
        Self::ReopenRequired
    }

    /// This error, told by a store that took the vnode at `base` for the root of its value:
    /// the path that it tells, if any, goes on from `base`.
    #[cold]
    pub(crate) fn below(mut self, base: &VPath) -> Self {
        if let Self::PathNotFound(path)
        | Self::NodeWrittenTwice(path)
        | Self::NotUtf8(path)
        | Self::UnexpectedKey(path)
        | Self::UnexpectedNode {
            path,
            ..
        }
        | Self::VariantNotFound {
            path,
            ..
        }
        | Self::IndexOutOfRange {
            path,
            ..
        } = &mut self
        {
            *path = base.join(path);
        }

        self
    }
}

/// What the message of [`AdbError::LinkedValueNotFound`] ends with: the table where the link leads, if there is one.
fn place_of_linked(table: Option<&str>) -> String {
    match table {
        Some(table) => format!(" in table '{table}'"),
        None => String::from(", whose table does not exist"),
    }
}

/// What the message of [`AdbError::VariantNotFound`] ends with: the tag that the value holds, if any,
/// then what the enum expects, if it says so.
fn tag_and_expecting(tag: Option<&str>, expecting: Option<&str>) -> String {
    let tag = tag.map(|tag| format!(", tagged '{tag}'")).unwrap_or_default();
    let expecting = expecting
        .map(|expecting| format!(": expected {expecting}"))
        .unwrap_or_default();

    tag + &expecting
}

/// What the message of [`AdbError::SharedKeys`] ends with: two of the entities that hold one key of the index,
/// where its report, of any length, names them all.
fn holders_of_one_key(report: &IndexReport) -> String {
    match report.shared().first().map(SharedKey::entities) {
        Some([one, other, ..]) => format!(": '{one}' and '{other}' hold the same key"),
        // The report of an index with no such key, which only an application puts in this error.
        _ => String::new(),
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
    use std::assert_matches;

    use super::*;
    use crate::{
        index::{IndexColumn, IndexDef},
        ArborDb,
    };

    #[test]
    fn engine_wraps_a_source_error_opaquely() {
        let err = AdbError::engine(std::io::Error::other("boom"));

        assert_matches!(err, AdbError::Engine(_));
        assert!(err.to_string().contains("storage engine error"));
    }

    #[test]
    fn a_failure_of_the_system_is_told_by_its_own_error_which_is_the_source_too() {
        let error = AdbError::Io(io::Error::from(io::ErrorKind::StorageFull));
        let source = error
            .source()
            .and_then(|source| source.downcast_ref::<io::Error>())
            .unwrap();

        assert_eq!(source.kind(), io::ErrorKind::StorageFull);
        assert_eq!(error.to_string(), format!("I/O error: {source}"));
    }

    #[test]
    fn an_error_put_below_a_path_goes_on_from_there_where_it_tells_a_path() {
        let at = || VPath::root().child_name("x").child_index(2);
        let base = VPath::root().child_name("held").child_key("..");

        let errors = [
            AdbError::PathNotFound(at()),
            AdbError::NodeWrittenTwice(at()),
            AdbError::NotUtf8(at()),
            AdbError::UnexpectedKey(at()),
            AdbError::UnexpectedNode {
                path:     at(),
                expected: "list",
                found:    "leaf",
            },
            AdbError::VariantNotFound {
                path:      at(),
                tag:       None,
                expecting: None,
            },
            AdbError::IndexOutOfRange {
                path:  at(),
                index: 2,
                len:   0,
            },
        ];

        for error in errors {
            let told = error.to_string();
            assert!(told.contains("x[2]"), "{told}");

            assert_eq!(error.below(&base).to_string(), told.replace("x[2]", "held/../x[2]"));
        }

        // Any other is as it was.
        let conversion = || AdbError::Conversion(String::from("x[2]"));
        assert_eq!(conversion().below(&base).to_string(), conversion().to_string());
    }

    #[test]
    fn a_link_to_nothing_is_told_with_the_table_that_it_leads_to_where_there_is_one() {
        let message = |table: Option<&str>| {
            AdbError::LinkedValueNotFound {
                table: table.map(String::from),
                key:   AKey::from(7),
            }
            .to_string()
        };
        let key = "key:00000000-0000-0000-0000-000000000007";

        assert_eq!(
            message(Some("users")),
            format!("linked value not found: {key} in table 'users'")
        );
        assert_eq!(
            message(None),
            format!("linked value not found: {key}, whose table does not exist")
        );
    }

    #[test]
    fn a_refused_repair_names_no_entity_where_its_report_tells_of_no_shared_key() {
        let columns = vec![IndexColumn::asc(VPath::root().child_name("age"))];
        let by_age = IndexDef::new(String::from("by_age"), String::from("*"), columns, true);

        let table = ArborDb::create_in_memory().unwrap().open_table("t").unwrap();
        table.create_index(&by_age).unwrap();

        // Only an application puts the report of such an index in this error.
        let report = Box::new(table.check_index("by_age").unwrap());
        assert_eq!(
            AdbError::SharedKeys {
                report,
            }
            .to_string(),
            "unique index 'by_age' cannot be repaired"
        );
    }

    #[test]
    fn a_value_that_no_variant_takes_is_told_with_its_tag_and_with_what_the_enum_expects() {
        let message = |tag: Option<&str>, expecting| {
            AdbError::VariantNotFound {
                path: VPath::root().child_name("event"),
                tag: tag.map(String::from),
                expecting,
            }
            .to_string()
        };

        assert_eq!(message(None, None), "no variant takes the value at 'event'");
        assert_eq!(
            message(Some("Stop"), None),
            "no variant takes the value at 'event', tagged 'Stop'"
        );
        assert_eq!(
            message(None, Some("an event")),
            "no variant takes the value at 'event': expected an event"
        );
        assert_eq!(
            message(Some("Stop"), Some("an event")),
            "no variant takes the value at 'event', tagged 'Stop': expected an event"
        );
    }
}
