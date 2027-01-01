//! [`Requirement`]: a feature that a database requires once a transaction writes what relies on it.

use std::sync::atomic::{AtomicBool, Ordering};

use redb::WriteTransaction;

use crate::{
    engine::{require_feature, EngineResult, META_TABLE},
    error::AdbResult,
};

/// A feature that a database requires once a transaction writes what ArborDb 1.0.0 cannot read, or cannot maintain:
/// that release then refuses to open the file, rather than corrupt it.
///
/// The commit of the first such transaction records the feature in the file, along with what it writes.
/// This remembers that the file does, so that no later commit updates `$metadata` for it.
pub(crate) struct Requirement {
    /// The name that the file records for the feature.
    feature:  &'static str,
    /// Whether the file is known to record the feature. Only ever set (never cleared): a `true` is exact,
    /// while a stale `false` merely has the feature recorded again, which is idempotent.
    recorded: AtomicBool,
}

impl Requirement {
    /// The requirement of `feature` by a database whose file records `features` as it is opened.
    pub(super) fn new(feature: &'static str, features: &[String]) -> Self {
        Self {
            feature,
            recorded: AtomicBool::new(features.iter().any(|name| name == feature)),
        }
    }

    /// Records the feature in the `$metadata` of `txn`, which is about to commit what relies on it,
    /// unless the file is known to record it already.
    /// Returns whether it did: call [`mark`](Self::mark) once `txn` is committed.
    pub(crate) fn record(&self, txn: &WriteTransaction) -> AdbResult<bool> {
        if self.recorded.load(Ordering::Acquire) {
            return Ok(false);
        }

        let mut meta = txn.open_table(META_TABLE).engine()?;
        require_feature(&mut meta, self.feature)?;

        Ok(true)
    }

    /// Remembers that the file records the feature, once a transaction that [recorded](Self::record) it is committed.
    pub(crate) fn mark(&self) {
        self.recorded.store(true, Ordering::Release);
    }
}

#[cfg(test)]
mod tests {
    use redb::{backends::InMemoryBackend, Database, ReadableDatabase};

    use super::*;
    use crate::engine::required_features;

    /// The commit of a transaction that recorded the feature may fail: the next one then records it in turn.
    #[test]
    fn each_transaction_records_the_feature_until_one_of_them_is_committed() {
        let db = Database::builder().create_with_backend(InMemoryBackend::new()).unwrap();
        let requirement = Requirement::new("foreign-keys", &[String::from("table-names")]);

        for commits in [false, true] {
            let txn = db.begin_write().unwrap();
            assert!(requirement.record(&txn).unwrap(), "commits: {commits}");

            if commits {
                txn.commit().unwrap();
                requirement.mark();
            }
        }

        let txn = db.begin_write().unwrap();
        assert!(!requirement.record(&txn).unwrap());
        drop(txn);

        let meta = db.begin_read().unwrap().open_table(META_TABLE).unwrap();
        assert_eq!(required_features(&meta).unwrap(), ["foreign-keys"]);
    }
}
