//! [`Generational`]: one database generation's cached entries, in an LRU bounded by
//! entry count and by total weight.
//!
//! A cached resolution or blob holds only for the generation it was read under, and a
//! commit moves the database-wide generation on. So the LRU holds the entries of a
//! **single** generation — the newest one it has been shown — and lets them all go the
//! moment a newer one appears, instead of leaving each commit's stale entries behind
//! until eviction reaches them:
//!
//! - a lookup hits only under the held generation;
//! - an insert from an older snapshot is refused, so a stale reader never fills the cache with an outdated version;
//! - an insert or a [`retire`](Generational::retire) under a newer generation first retires every held entry.

use std::{borrow::Borrow, hash::Hash};

use lru::LruCache;

/// The entries a newer generation retired, handed back so that the caller drops them
/// only after releasing the lock it holds the cache under.
pub(super) type Retired<K, V> = Option<LruCache<K, V>>;

/// One generation's cached entries, least-recently-used first out.
pub(super) struct Generational<K: Hash + Eq, V> {
    /// The generation every held entry was read under.
    generation: u64,
    /// The held entries.
    entries:    LruCache<K, V>,
    /// The most entries held at once.
    capacity:   usize,
    /// The most total weight held at once.
    budget:     usize,
    /// The total weight of the held entries.
    weight:     usize,
    /// The weight an entry counts against the budget.
    weigh:      fn(&V) -> usize,
}

impl<K: Hash + Eq, V> Generational<K, V> {
    /// An empty cache holding at most `capacity` entries, each weighing nothing.
    pub(super) fn new(capacity: usize) -> Self {
        Self {
            generation: 0,
            // Bounded by hand below, so the map grows with use instead of reserving
            // `capacity` slots up front — and again after every retirement.
            entries: LruCache::unbounded(),
            capacity,
            budget: usize::MAX,
            weight: 0,
            weigh: |_| 0,
        }
    }

    /// Also bounds the total weight of the held entries by `budget`, an entry weighing
    /// `weigh(entry)`.
    pub(super) fn with_budget(self, budget: usize, weigh: fn(&V) -> usize) -> Self {
        Self {
            budget,
            weigh,
            ..self
        }
    }

    /// The entry for `key` read under `generation`, now the most recently used. Misses
    /// under any other generation.
    pub(super) fn get<Q>(&mut self, generation: u64, key: &Q) -> Option<&V>
    where
        K: Borrow<Q>,
        Q: Hash + Eq + ?Sized, {
        if generation != self.generation {
            return None;
        }

        self.entries.get(key)
    }

    /// Caches `value` for `key`, read under `generation`, then evicts the least
    /// recently used entries until both bounds hold again. Refused from a snapshot
    /// older than the held generation; a newer one first retires every held entry,
    /// which it returns. An entry heavier than the whole budget is never held.
    pub(super) fn put(&mut self, generation: u64, key: K, value: V) -> Retired<K, V> {
        if generation < self.generation {
            return None;
        }

        let retired = self.retire(generation);

        let weight = (self.weigh)(&value);
        if weight > self.budget {
            return retired;
        }

        if let Some(replaced) = self.entries.put(key, value) {
            self.weight -= (self.weigh)(&replaced);
        }
        self.weight += weight;

        while (self.entries.len() > self.capacity || self.weight > self.budget)
            && let Some((_, evicted)) = self.entries.pop_lru()
        {
            self.weight -= (self.weigh)(&evicted);
        }

        retired
    }

    /// Moves the cache on to `generation` if it is newer than the held one, retiring
    /// every held entry — they belong to an older generation, which no new snapshot
    /// reads. Returns the retired entries; an older or equal generation changes nothing.
    pub(super) fn retire(&mut self, generation: u64) -> Retired<K, V> {
        if generation <= self.generation {
            return None;
        }

        self.generation = generation;
        self.weight = 0;

        (!self.entries.is_empty()).then(|| std::mem::replace(&mut self.entries, LruCache::unbounded()))
    }

    /// The number of held entries.
    #[cfg(test)]
    pub(super) fn len(&self) -> usize {
        self.entries.len()
    }

    /// The total weight of the held entries.
    #[cfg(test)]
    pub(super) fn weight(&self) -> usize {
        self.weight
    }

    /// The generation the held entries were read under.
    #[cfg(test)]
    pub(super) fn generation(&self) -> u64 {
        self.generation
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A cache of byte strings weighing their length, within `budget` bytes.
    fn weighed(capacity: usize, budget: usize) -> Generational<u32, Vec<u8>> {
        Generational::new(capacity).with_budget(budget, |bytes: &Vec<u8>| bytes.len())
    }

    #[test]
    fn a_lookup_hits_only_under_the_held_generation() {
        let mut cache = Generational::new(4);
        assert!(cache.put(3, "a", 1).is_none());

        assert_eq!(cache.get(3, "a"), Some(&1));
        assert_eq!(cache.get(2, "a"), None);
        assert_eq!(cache.get(4, "a"), None);
    }

    #[test]
    fn a_newer_generation_retires_the_held_entries() {
        let mut cache = Generational::new(4);
        cache.put(1, "a", 1);
        cache.put(1, "b", 2);

        // The first insert of generation 2 hands back both stale entries.
        let retired = cache.put(2, "c", 3).expect("the stale entries are retired");
        assert_eq!(retired.len(), 2);

        assert_eq!(cache.generation(), 2);
        assert_eq!(cache.len(), 1);
        assert_eq!(cache.get(2, "c"), Some(&3));
        assert_eq!(cache.get(1, "a"), None);
    }

    #[test]
    fn a_stale_snapshot_never_refills_the_cache() {
        let mut cache = Generational::new(4);
        cache.put(5, "a", 1);

        // An insert from an older snapshot is refused and retires nothing.
        assert!(cache.put(4, "b", 2).is_none());
        assert_eq!(cache.len(), 1);
        assert_eq!(cache.get(5, "a"), Some(&1));
        assert_eq!(cache.get(4, "b"), None);
    }

    #[test]
    fn retire_moves_on_only_to_a_newer_generation() {
        let mut cache = Generational::new(4);
        cache.put(2, "a", 1);

        // The held generation or an older one changes nothing.
        assert!(cache.retire(2).is_none());
        assert!(cache.retire(1).is_none());
        assert_eq!(cache.get(2, "a"), Some(&1));

        let retired = cache.retire(3).expect("the held entry is retired");
        assert_eq!(retired.len(), 1);
        assert_eq!(cache.generation(), 3);
        assert_eq!(cache.len(), 0);

        // An empty cache moves on without handing anything back.
        assert!(cache.retire(4).is_none());
        assert_eq!(cache.generation(), 4);
    }

    #[test]
    fn the_capacity_evicts_the_least_recently_used_entries() {
        let mut cache = Generational::new(2);
        cache.put(1, "a", 1);
        cache.put(1, "b", 2);

        // Touching `a` leaves `b` the least recently used, so `c` evicts it.
        assert_eq!(cache.get(1, "a"), Some(&1));
        cache.put(1, "c", 3);

        assert_eq!(cache.len(), 2);
        assert_eq!(cache.get(1, "b"), None);
        assert_eq!(cache.get(1, "a"), Some(&1));
        assert_eq!(cache.get(1, "c"), Some(&3));
    }

    #[test]
    fn the_budget_evicts_until_the_weight_fits() {
        let mut cache = weighed(16, 10);
        cache.put(1, 1, vec![0; 4]);
        cache.put(1, 2, vec![0; 4]);
        assert_eq!(cache.weight(), 8);

        // Six more bytes overflow the budget: the oldest entry goes.
        cache.put(1, 3, vec![0; 6]);
        assert_eq!(cache.weight(), 10);
        assert_eq!(cache.get(1, &1), None);
        assert!(cache.get(1, &2).is_some());
        assert!(cache.get(1, &3).is_some());
    }

    #[test]
    fn replacing_an_entry_reweighs_it() {
        let mut cache = weighed(16, 100);
        cache.put(1, 1, vec![0; 30]);
        cache.put(1, 1, vec![0; 10]);

        assert_eq!(cache.len(), 1);
        assert_eq!(cache.weight(), 10);
    }

    #[test]
    fn an_entry_heavier_than_the_budget_is_never_held() {
        let mut cache = weighed(16, 10);
        cache.put(1, 1, vec![0; 4]);

        // Too heavy to fit even alone: refused outright, evicting nothing.
        cache.put(1, 2, vec![0; 11]);
        assert_eq!(cache.len(), 1);
        assert_eq!(cache.weight(), 4);
        assert!(cache.get(1, &1).is_some());
        assert_eq!(cache.get(1, &2), None);

        // From a newer generation, it still retires what was held.
        assert!(cache.put(2, 3, vec![0; 11]).is_some());
        assert_eq!(cache.len(), 0);
        assert_eq!(cache.weight(), 0);
    }
}
