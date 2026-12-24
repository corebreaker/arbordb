//! The refusals of the derive that are reported at once, each where it points: [`all`] of a list,
//! those of a list of results ([`gather`]), or of two results ([`both`]).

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

/// The values of `results`, or the refusals of every one that has some, reported at once,
/// where a `collect` would stop at the first.
pub(crate) fn gather<T>(results: impl IntoIterator<Item = SynResult<T>>) -> SynResult<Vec<T>> {
    let mut values = Vec::new();
    let mut refusals = Vec::new();

    for result in results {
        match result {
            Ok(value) => values.push(value),
            // no-coverage:start — attribute-validation error (invalid input never compiles)
            Err(refused) => refusals.push(refused),
            // no-coverage:stop
        }
    }

    all(refusals)?;

    Ok(values)
}

/// The values of `first` and `second`, or the refusals of each that has some, reported at once,
/// where a `?` on the first would keep back those of the second.
pub(crate) fn both<A, B>(first: SynResult<A>, second: SynResult<B>) -> SynResult<(A, B)> {
    match (first, second) {
        (Ok(first), Ok(second)) => Ok((first, second)),
        // no-coverage:start — attribute-validation error (invalid input never compiles)
        (Err(mut refused), Err(other)) => {
            refused.combine(other);

            Err(refused)
        }
        (Err(refused), Ok(_)) | (Ok(_), Err(refused)) => Err(refused),
        // no-coverage:stop
    }
}
