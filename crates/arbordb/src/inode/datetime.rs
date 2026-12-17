//! [`NodeTimestamps`] — the public, decoded form of an a-node's created / modified /
//! accessed times, handed back by the `entry-timestamps` read API. Its on-disk
//! counterpart is [`UnderlyingTimestamps`](super::underlying_timestamps::UnderlyingTimestamps).

use chrono::{DateTime, Utc};

/// The created / modified / accessed timestamps of an a-node (a file or directory),
/// available with the `entry-timestamps` feature.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NodeTimestamps {
    /// When the a-node was first created.
    created: DateTime<Utc>,

    /// When the a-node's content was last modified.
    modified: DateTime<Utc>,

    /// When the a-node was last read. Updated lazily: reads buffer the access time in
    /// memory, and it is persisted on the next committed write or by
    /// [`ArborDb::flush_access_times`](crate::ArborDb::flush_access_times).
    /// A read of a read-only handle records none: one on a database opened read-only,
    /// or, under `permissions`, the guest of a protected database.
    accessed: DateTime<Utc>,
}

impl NodeTimestamps {
    /// Builds a timestamp triple from its `created`, `modified` and `accessed` parts.
    pub fn new(created: DateTime<Utc>, modified: DateTime<Utc>, accessed: DateTime<Utc>) -> Self {
        Self {
            created,
            modified,
            accessed,
        }
    }

    /// When the a-node was first created.
    pub fn created(&self) -> DateTime<Utc> {
        self.created
    }

    /// Overrides the creation time.
    pub fn set_created(&mut self, created: DateTime<Utc>) {
        self.created = created;
    }

    /// When the a-node's content was last modified.
    pub fn modified(&self) -> DateTime<Utc> {
        self.modified
    }

    /// Overrides the last-modified time.
    pub fn set_modified(&mut self, modified: DateTime<Utc>) {
        self.modified = modified;
    }

    /// When the a-node was last read (see the field docs for the lazy-flush caveat).
    /// A read of a read-only handle records none: one on a database opened read-only,
    /// or, under `permissions`, the guest of a protected database.
    pub fn accessed(&self) -> DateTime<Utc> {
        self.accessed
    }

    /// Overrides the last-accessed time.
    pub fn set_accessed(&mut self, accessed: DateTime<Utc>) {
        self.accessed = accessed;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accessors_and_setters_round_trip_each_field() {
        let t0 = DateTime::<Utc>::from_timestamp(0, 0).unwrap();
        let t1 = DateTime::<Utc>::from_timestamp(1, 0).unwrap();

        let mut times = NodeTimestamps::new(t0, t0, t0);
        assert_eq!(times.created(), t0);
        assert_eq!(times.modified(), t0);
        assert_eq!(times.accessed(), t0);

        times.set_created(t1);
        times.set_modified(t1);
        times.set_accessed(t1);
        assert_eq!(times.created(), t1);
        assert_eq!(times.modified(), t1);
        assert_eq!(times.accessed(), t1);
    }
}
