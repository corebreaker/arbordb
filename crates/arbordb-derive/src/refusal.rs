//! [`all`]: the refusals of the derive that are reported at once, each where it points.

use syn::{Error, Result as SynResult};

/// Fails with every one of `refusals`, reported at once, each where it points, unless there is none:
/// the derive then reports all that it refuses, where a `?` on each refusal would stop at the first.
pub(crate) fn all(refusals: Vec<Error>) -> SynResult<()> {
    let mut refusals = refusals.into_iter();

    let Some(mut refused) = refusals.next() else {
        return Ok(());
    };

    // no-coverage:start — attribute-validation error (invalid input never compiles)
    refused.extend(refusals);

    Err(refused)
    // no-coverage:stop
}
