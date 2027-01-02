//! What several test files share.

use std::assert_matches;

use arbordb::{AdbError, AdbResult, ArborDb};

/// Asserts that `opened`, the answer of an `open` or of a `create`, is the refusal of a database that is open already.
#[track_caller]
pub fn assert_already_open(opened: AdbResult<ArborDb>) {
    assert_matches!(opened.map(drop), Err(AdbError::AlreadyOpen));
}
