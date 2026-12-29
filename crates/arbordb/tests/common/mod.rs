//! What several test files share.

use std::assert_matches;

use redb::DatabaseError;

use arbordb::{AdbError, AdbResult, ArborDb};

/// Asserts that `opened`, the answer of an `open` or of a `create`, is the refusal of a database that is open already.
///
/// It goes by the type of the engine's error, not by its text, which another release of the engine may change.
#[track_caller]
pub fn assert_already_open(opened: AdbResult<ArborDb>) {
    assert_matches!(
        opened.map(drop),
        Err(AdbError::Engine(source)) if matches!(source.downcast_ref(), Some(DatabaseError::DatabaseAlreadyOpen))
    );
}
