//! [`BlobCacheLimits`]: which entries a table's blob cache keeps a copy of, and how
//! much of them it holds in all.

/// The largest entry a table's blob cache keeps a copy of, unless configured.
pub(crate) const DEFAULT_MAX_ENTRY: usize = 64 * 1024;

/// The most memory a table's blob cache holds at once, unless configured.
pub(crate) const DEFAULT_SIZE: usize = 32 * 1024 * 1024;

/// What each cached entry costs besides its own bytes — its LRU node, its map slot and
/// the reference counts of its copy. It counts against the cache's size too, so that
/// a crowd of tiny entries cannot outgrow it.
const ENTRY_OVERHEAD: usize = 128;

/// Which entries a table's blob cache keeps a private copy of — those of up to
/// [`max_entry`](Self::max_entry) bytes — and how much memory it holds them in, as set
/// through [`ArborDbBuilder`](crate::ArborDbBuilder).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct BlobCacheLimits {
    /// The largest entry the cache keeps a copy of; a larger one is read in place.
    pub(crate) max_entry: usize,
    /// The most memory the cache holds at once: each entry's bytes plus a fixed
    /// bookkeeping cost (see [`weight`](Self::weight)).
    pub(crate) size:      usize,
}

impl BlobCacheLimits {
    /// Whether the cache keeps a copy of an entry of `len` bytes: one within the entry
    /// limit, which also fits the whole cache.
    pub(crate) fn admits(&self, len: usize) -> bool {
        len <= self.max_entry && Self::weight(len) <= self.size
    }

    /// What an entry of `len` bytes counts against the cache's size.
    pub(crate) fn weight(len: usize) -> usize {
        len.saturating_add(ENTRY_OVERHEAD)
    }
}

impl Default for BlobCacheLimits {
    fn default() -> Self {
        Self {
            max_entry: DEFAULT_MAX_ENTRY,
            size:      DEFAULT_SIZE,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Limits keeping entries of up to `max_entry` bytes, within `size` bytes.
    fn limits(max_entry: usize, size: usize) -> BlobCacheLimits {
        BlobCacheLimits {
            max_entry,
            size,
        }
    }

    #[test]
    fn an_entry_is_admitted_up_to_the_entry_limit() {
        let limits = limits(100, 1_000);

        assert!(limits.admits(1));
        assert!(limits.admits(100));
        assert!(!limits.admits(101));

        let defaults = BlobCacheLimits::default();
        assert!(defaults.admits(DEFAULT_MAX_ENTRY));
        assert!(!defaults.admits(DEFAULT_MAX_ENTRY + 1));
    }

    #[test]
    fn an_entry_the_whole_cache_cannot_hold_is_never_admitted() {
        let limits = limits(usize::MAX, 1_000);

        assert!(limits.admits(1_000 - ENTRY_OVERHEAD));
        assert!(!limits.admits(1_000 - ENTRY_OVERHEAD + 1));
        assert!(!limits.admits(usize::MAX));
    }

    #[test]
    fn a_zero_limit_admits_no_entry() {
        // Every entry holds at least the tag of its head, so none is empty.
        assert!(!limits(0, DEFAULT_SIZE).admits(1));
        assert!(!limits(DEFAULT_MAX_ENTRY, 0).admits(1));
    }
}
