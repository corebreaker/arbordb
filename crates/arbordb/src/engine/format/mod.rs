//! The on-disk formats of a database: what tells one from another stands behind one trait, [`Format`].
//!
//! A database keeps the format that it was created with. Its `$metadata` records the version of it,
//! and the open picks the implementation that goes with it ([`of_version`]):
//!
//! - [`Format1`] is that of the databases that ArborDb 1.0.0 created. This release opens them, and writes nothing in
//!   them that would have them be of another one.
//! - [`Format2`] is that of the databases that this release creates. The entry of each a-node records its parent, the
//!   directory that holds it. ArborDb 1.0.0 refuses to open such a database, whose format is past its own.
//!
//! The entries tell their form by themselves (see the `entry` module), so that a read asks for no format:
//! a format decides what a write puts in an entry.

mod format_1;
mod format_2;

use self::{format_1::Format1, format_2::Format2};
use crate::{
    error::{AdbError, AdbResult},
    AKey,
};

use std::fmt::Debug;

/// What an on-disk format of a database has of its own (see the module docs).
pub(crate) trait Format: Debug + Send + Sync {
    /// What the entry of an a-node records of `parent`, the directory that holds it: its key, or nothing.
    /// The root, which no directory holds, is its own parent.
    fn recorded_parent(&self, parent: AKey) -> Option<AKey>;
}

/// The version of the newest format, past which this build opens no database.
const NEWEST: u64 = 2;

/// The version of the format of a database that this build creates: the newest one,
/// but under `--cfg arbordb_format_1`, for the tests to run on databases of the format of ArborDb 1.0.0 too.
pub(super) const NEW_DATABASE: u64 = cfg_select! {
    arbordb_format_1 => 1,
    _ => NEWEST,
};

/// The format of a database that records `version`.
pub(super) fn of_version(version: u64) -> AdbResult<&'static dyn Format> {
    match version {
        1 => Ok(&Format1),
        2 => Ok(&Format2),
        0 => Err(AdbError::Corrupt("invalid on-disk format version".into())),
        _ => Err(AdbError::SchemaMismatch(format!(
            "on-disk format version {version} is newer than this build's {NEWEST}"
        ))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::assert_matches;

    #[test]
    fn each_version_up_to_the_newest_has_a_format_of_its_own() {
        let parent = AKey::generate();

        assert_eq!(of_version(1).unwrap().recorded_parent(parent), None);
        assert_eq!(of_version(2).unwrap().recorded_parent(parent), Some(parent));

        assert_matches!(of_version(0), Err(AdbError::Corrupt(_)));
        assert_matches!(of_version(NEWEST + 1), Err(AdbError::SchemaMismatch(_)));
        assert_matches!(of_version(u64::MAX), Err(AdbError::SchemaMismatch(_)));
    }

    #[test]
    fn a_new_database_takes_the_newest_format_but_in_the_tests_of_the_first_one() {
        assert_eq!(NEW_DATABASE, if cfg!(arbordb_format_1) { 1 } else { NEWEST });
    }
}
