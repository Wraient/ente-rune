//! Least-recently-used bookkeeping bounded by entry count and bytes.
//!
//! The cache stores keys and their sizes, not the pixels: the owner keeps the pixel handles
//! (for the UI, the texture-backed handle the grid draws) and drops the ones this reports as
//! evicted, so decoded bytes exist once.

use std::collections::{BTreeMap, HashMap};
use std::hash::Hash;

/// Upper bounds for a [`ByteLru`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Budget {
    pub entries: usize,
    pub bytes: usize,
}

impl Budget {
    /// While the window is in use: 48 MiB of decoded thumbnail pixels (PLAN D6, the same budget
    /// opencode-rune's image cache uses).
    pub const ACTIVE: Budget = Budget {
        entries: 4096,
        bytes: 48 * 1024 * 1024,
    };
    /// At rest (no input or scrolling for a while): half of it.
    pub const IDLE: Budget = Budget {
        entries: 2048,
        bytes: 24 * 1024 * 1024,
    };
}

pub struct ByteLru<K> {
    entries: HashMap<K, (usize, u64)>,
    /// Use stamp → key, oldest first.
    order: BTreeMap<u64, K>,
    next_stamp: u64,
    bytes: usize,
    peak_bytes: usize,
    budget: Budget,
}

impl<K: Hash + Eq + Clone> ByteLru<K> {
    pub fn new(budget: Budget) -> Self {
        Self {
            entries: HashMap::new(),
            order: BTreeMap::new(),
            next_stamp: 0,
            bytes: 0,
            peak_bytes: 0,
            budget,
        }
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn bytes(&self) -> usize {
        self.bytes
    }

    /// The most bytes held at once since creation (after each insert's evictions).
    pub fn peak_bytes(&self) -> usize {
        self.peak_bytes
    }

    pub fn budget(&self) -> Budget {
        self.budget
    }

    pub fn contains(&self, key: &K) -> bool {
        self.entries.contains_key(key)
    }

    pub fn entry_bytes(&self, key: &K) -> Option<usize> {
        self.entries.get(key).map(|&(bytes, _)| bytes)
    }

    fn stamp(&mut self) -> u64 {
        self.next_stamp += 1;
        self.next_stamp
    }

    /// Records `key` as `bytes` large and most recently used, then evicts least recently used
    /// keys until the budget holds. `key` itself and keys `protect` accepts (the ones on screen)
    /// are never evicted, so the budget can be exceeded while more than it is shown. Returns
    /// the evicted keys, oldest first; the caller drops their pixels.
    pub fn insert(&mut self, key: K, bytes: usize, protect: impl Fn(&K) -> bool) -> Vec<K> {
        self.remove(&key);
        let stamp = self.stamp();
        self.order.insert(stamp, key.clone());
        self.entries.insert(key, (bytes, stamp));
        self.bytes += bytes;
        let evicted = self.evict(Some(stamp), protect);
        self.peak_bytes = self.peak_bytes.max(self.bytes);
        evicted
    }

    /// Marks `key` most recently used. False when it is not cached.
    pub fn touch(&mut self, key: &K) -> bool {
        let Some(old) = self.entries.get(key).map(|&(_, stamp)| stamp) else {
            return false;
        };
        let stamp = self.stamp();
        if let Some(k) = self.order.remove(&old) {
            self.order.insert(stamp, k);
        }
        if let Some(entry) = self.entries.get_mut(key) {
            entry.1 = stamp;
        }
        true
    }

    pub fn remove(&mut self, key: &K) -> bool {
        let Some((bytes, stamp)) = self.entries.remove(key) else {
            return false;
        };
        self.order.remove(&stamp);
        self.bytes -= bytes;
        true
    }

    /// Changes the budget (active ↔ idle) and evicts down to it, sparing `protect`ed keys.
    pub fn set_budget(&mut self, budget: Budget, protect: impl Fn(&K) -> bool) -> Vec<K> {
        self.budget = budget;
        self.evict(None, protect)
    }

    /// Forgets everything (account switch, library reload). Returns every key.
    pub fn clear(&mut self) -> Vec<K> {
        self.bytes = 0;
        self.entries.clear();
        std::mem::take(&mut self.order).into_values().collect()
    }

    fn over(&self) -> bool {
        self.entries.len() > self.budget.entries || self.bytes > self.budget.bytes
    }

    fn evict(&mut self, newest: Option<u64>, protect: impl Fn(&K) -> bool) -> Vec<K> {
        let mut evicted = Vec::new();
        if !self.over() {
            return evicted;
        }
        let candidates: Vec<(u64, K)> = self
            .order
            .iter()
            .filter(|(s, k)| Some(**s) != newest && !protect(k))
            .map(|(s, k)| (*s, k.clone()))
            .collect();
        for (_, key) in candidates {
            if !self.over() {
                break;
            }
            self.remove(&key);
            evicted.push(key);
        }
        evicted
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NONE: fn(&u32) -> bool = |_| false;

    fn lru(entries: usize, bytes: usize) -> ByteLru<u32> {
        ByteLru::new(Budget { entries, bytes })
    }

    #[test]
    fn evicts_least_recently_used_when_bytes_overflow() {
        let mut c = lru(100, 300);
        assert!(c.insert(1, 100, NONE).is_empty());
        assert!(c.insert(2, 100, NONE).is_empty());
        assert!(c.insert(3, 100, NONE).is_empty());
        assert!(c.touch(&1));
        assert_eq!(c.insert(4, 100, NONE), vec![2], "2 is now the oldest");
        assert_eq!(c.bytes(), 300);
        assert!(c.contains(&1) && c.contains(&3) && c.contains(&4));
    }

    #[test]
    fn evicts_by_entry_count_too() {
        let mut c = lru(2, usize::MAX);
        c.insert(1, 1, NONE);
        c.insert(2, 1, NONE);
        assert_eq!(c.insert(3, 1, NONE), vec![1]);
        assert_eq!(c.len(), 2);
    }

    #[test]
    fn protected_keys_survive_and_may_exceed_the_budget() {
        let mut c = lru(100, 200);
        c.insert(1, 100, NONE);
        c.insert(2, 100, NONE);
        // Everything older is on screen: nothing can go, so the cache runs over budget.
        assert!(c.insert(3, 100, |k| *k <= 2).is_empty());
        assert_eq!(c.bytes(), 300);
        assert_eq!(c.peak_bytes(), 300);
        // Once 1 scrolls away it is evicted on the next insert.
        assert_eq!(c.insert(4, 50, |k| *k == 2 || *k == 3), vec![1]);
    }

    #[test]
    fn a_single_entry_larger_than_the_budget_is_kept_until_replaced() {
        let mut c = lru(100, 10);
        assert!(c.insert(1, 50, NONE).is_empty());
        assert_eq!(c.insert(2, 5, NONE), vec![1]);
    }

    #[test]
    fn reinserting_replaces_size_without_double_counting() {
        let mut c = lru(100, 1000);
        c.insert(7, 100, NONE);
        c.insert(7, 40, NONE);
        assert_eq!((c.len(), c.bytes()), (1, 40));
        assert!(c.remove(&7));
        assert_eq!(c.bytes(), 0);
        assert!(!c.remove(&7));
    }

    #[test]
    fn idle_budget_halves_the_cache_sparing_what_is_shown() {
        let mib = 1024 * 1024;
        let mut c = ByteLru::new(Budget::ACTIVE);
        for id in 0..48u32 {
            assert!(c.insert(id, mib, NONE).is_empty());
        }
        let evicted = c.set_budget(Budget::IDLE, |k| *k < 4);
        assert_eq!(evicted, (4..28).collect::<Vec<_>>(), "oldest unprotected go first");
        assert_eq!(c.bytes(), 24 * mib);
        assert!(c.set_budget(Budget::ACTIVE, NONE).is_empty());
    }

    #[test]
    fn clear_returns_every_key() {
        let mut c = lru(100, 1000);
        c.insert(1, 1, NONE);
        c.insert(2, 1, NONE);
        let mut keys = c.clear();
        keys.sort_unstable();
        assert_eq!(keys, vec![1, 2]);
        assert!(c.is_empty());
        assert_eq!(c.bytes(), 0);
    }
}
