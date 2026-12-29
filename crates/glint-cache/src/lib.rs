//! Memory-budgeted LRU cache for decoded images and textures.

mod budget;

pub use budget::{default_budget_bytes, total_ram_bytes};

use std::collections::{HashMap, HashSet};
use std::hash::Hash;

const NIL: usize = usize::MAX;

struct Node<K, V> {
    key: K,
    value: V,
    bytes: usize,
    pinned: bool,
    /// Neighbour towards the most recently used end.
    prev: usize,
    /// Neighbour towards the least recently used end.
    next: usize,
}

/// LRU cache bounded by the byte sizes its caller reports.
///
/// The most recently used entry is never evicted, so the budget may be exceeded by it and by pinned entries.
pub struct LruCache<K, V> {
    map: HashMap<K, usize>,
    /// Densely packed; removal swaps the last node into the hole.
    nodes: Vec<Node<K, V>>,
    pins: HashSet<K>,
    head: usize,
    tail: usize,
    used: usize,
    max: usize,
}

impl<K: Eq + Hash + Clone, V> LruCache<K, V> {
    /// Empty cache with a budget of `max_bytes`.
    pub fn new(max_bytes: usize) -> Self {
        Self {
            map: HashMap::new(),
            nodes: Vec::new(),
            pins: HashSet::new(),
            head: NIL,
            tail: NIL,
            used: 0,
            max: max_bytes,
        }
    }

    /// Store `value` as the most recent entry and return what was evicted, least recent first.
    /// A previous value under the same key is dropped, not returned.
    pub fn insert(&mut self, key: K, value: V, bytes: usize) -> Vec<(K, V)> {
        self.remove(&key);
        let idx = self.nodes.len();
        let pinned = self.pins.contains(&key);
        self.map.insert(key.clone(), idx);
        self.nodes.push(Node { key, value, bytes, pinned, prev: NIL, next: NIL });
        self.link_front(idx);
        self.used = self.used.saturating_add(bytes);
        self.evict()
    }

    /// Look up an entry and mark it most recently used.
    pub fn get(&mut self, key: &K) -> Option<&V> {
        let idx = *self.map.get(key)?;
        if idx != self.head {
            self.unlink(idx);
            self.link_front(idx);
        }
        Some(&self.nodes[idx].value)
    }

    /// Look up an entry without changing its recency.
    pub fn peek(&self, key: &K) -> Option<&V> {
        self.map.get(key).map(|&idx| &self.nodes[idx].value)
    }

    /// True when `key` is cached. Does not change its recency.
    pub fn contains(&self, key: &K) -> bool {
        self.map.contains_key(key)
    }

    /// Take an entry out, pinned or not. The key itself stays in the pin set.
    pub fn remove(&mut self, key: &K) -> Option<V> {
        let idx = *self.map.get(key)?;
        Some(self.take(idx).1)
    }

    /// Take every entry out, pinned ones included, least recent first. The pin set is kept.
    pub fn clear(&mut self) -> Vec<(K, V)> {
        let mut out = Vec::with_capacity(self.nodes.len());
        while self.tail != NIL {
            out.push(self.take(self.tail));
        }
        out
    }

    /// Number of entries.
    pub fn len(&self) -> usize {
        self.nodes.len()
    }

    /// True when nothing is cached.
    pub fn is_empty(&self) -> bool {
        self.nodes.is_empty()
    }

    /// Sum of the reported sizes of all entries.
    pub fn used_bytes(&self) -> usize {
        self.used
    }

    /// Current budget.
    pub fn max_bytes(&self) -> usize {
        self.max
    }

    /// Change the budget and return what no longer fits, least recent first.
    pub fn set_max_bytes(&mut self, max_bytes: usize) -> Vec<(K, V)> {
        self.max = max_bytes;
        self.evict()
    }

    /// Replace the set of keys that are never evicted. Keys not cached yet are pinned once inserted.
    /// Newly unpinned entries stay until the next `insert` or `set_max_bytes`.
    pub fn pin(&mut self, keys: &[K]) {
        for key in self.pins.drain() {
            if let Some(&idx) = self.map.get(&key) {
                self.nodes[idx].pinned = false;
            }
        }
        for key in keys {
            if let Some(&idx) = self.map.get(key) {
                self.nodes[idx].pinned = true;
            }
            self.pins.insert(key.clone());
        }
    }

    /// All keys, most recent first.
    pub fn keys(&self) -> Vec<K> {
        let mut out = Vec::with_capacity(self.nodes.len());
        let mut idx = self.head;
        while idx != NIL {
            let node = &self.nodes[idx];
            out.push(node.key.clone());
            idx = node.next;
        }
        out
    }

    fn evict(&mut self) -> Vec<(K, V)> {
        let mut out = Vec::new();
        let mut idx = self.tail;
        while self.used > self.max && idx != self.head {
            let Node { pinned, prev, .. } = self.nodes[idx];
            if pinned {
                idx = prev;
                continue;
            }
            // `take` moves the last node into `idx`, so follow `prev` if it was that node.
            let last = self.nodes.len() - 1;
            out.push(self.take(idx));
            idx = if prev == last { idx } else { prev };
        }
        out
    }

    fn take(&mut self, idx: usize) -> (K, V) {
        self.unlink(idx);
        let node = self.nodes.swap_remove(idx);
        self.map.remove(&node.key);
        self.used = self.used.saturating_sub(node.bytes);

        if let Some(moved) = self.nodes.get(idx) {
            let (prev, next) = (moved.prev, moved.next);
            if let Some(slot) = self.map.get_mut(&moved.key) {
                *slot = idx;
            }
            self.set_next(prev, idx);
            self.set_prev(next, idx);
        }
        (node.key, node.value)
    }

    fn unlink(&mut self, idx: usize) {
        let (prev, next) = (self.nodes[idx].prev, self.nodes[idx].next);
        self.set_next(prev, next);
        self.set_prev(next, prev);
    }

    fn link_front(&mut self, idx: usize) {
        let old = self.head;
        self.nodes[idx].prev = NIL;
        self.nodes[idx].next = old;
        self.head = idx;
        self.set_prev(old, idx);
    }

    /// Point `idx` (or the list head, for `NIL`) at `next`.
    fn set_next(&mut self, idx: usize, next: usize) {
        match self.nodes.get_mut(idx) {
            Some(node) => node.next = next,
            None => self.head = next,
        }
    }

    /// Point `idx` (or the list tail, for `NIL`) back at `prev`.
    fn set_prev(&mut self, idx: usize, prev: usize) {
        match self.nodes.get_mut(idx) {
            Some(node) => node.prev = prev,
            None => self.tail = prev,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cache(max: usize, keys: &[u32]) -> LruCache<u32, String> {
        let mut c = LruCache::new(max);
        for &k in keys {
            assert!(c.insert(k, k.to_string(), 10).is_empty());
        }
        c
    }

    fn evicted(v: Vec<(u32, String)>) -> Vec<u32> {
        v.into_iter().map(|(k, _)| k).collect()
    }

    #[test]
    fn evicts_least_recent_first() {
        let mut c = cache(30, &[1, 2, 3]);
        assert_eq!(c.insert(4, "4".into(), 20), [(1, "1".to_string()), (2, "2".to_string())]);
        assert_eq!(c.keys(), [4, 3]);
        assert_eq!(c.used_bytes(), 30);
    }

    #[test]
    fn get_touches_but_peek_and_contains_do_not() {
        let mut c = cache(30, &[1, 2, 3]);
        assert_eq!(c.peek(&1).map(String::as_str), Some("1"));
        assert!(c.contains(&1));
        assert_eq!(c.keys(), [3, 2, 1]);
        assert_eq!(c.get(&1).map(String::as_str), Some("1"));
        assert_eq!(c.get(&2).map(String::as_str), Some("2"));
        assert_eq!(c.keys(), [2, 1, 3]);
        assert_eq!(evicted(c.insert(4, "4".into(), 10)), [3]);
        assert_eq!(c.get(&3), None);
    }

    #[test]
    fn replacing_fixes_bytes_and_recency() {
        let mut c = cache(30, &[1, 2, 3]);
        assert!(c.insert(1, "new".into(), 4).is_empty());
        assert_eq!((c.len(), c.used_bytes()), (3, 24));
        assert_eq!(c.keys(), [1, 3, 2]);
        assert_eq!(c.peek(&1).map(String::as_str), Some("new"));
        assert_eq!(evicted(c.insert(1, "big".into(), 20)), [2]);
        assert_eq!(c.used_bytes(), 30);
    }

    #[test]
    fn pinned_entries_survive_until_unpinned() {
        let mut c = cache(30, &[1, 2, 3]);
        c.pin(&[1, 3]);
        assert_eq!(evicted(c.insert(4, "4".into(), 10)), [2]);
        assert_eq!(evicted(c.insert(5, "5".into(), 30)), [4]);
        assert_eq!(c.keys(), [5, 3, 1]);
        assert_eq!(c.used_bytes(), 50);
        c.pin(&[3]);
        assert_eq!(evicted(c.set_max_bytes(30)), [1]);
        assert_eq!(c.keys(), [5, 3]);
    }

    #[test]
    fn pin_applies_to_later_inserts_and_replacements() {
        let mut c = cache(20, &[1]);
        c.pin(&[1, 2]);
        c.insert(2, "2".into(), 10);
        c.insert(1, "again".into(), 10);
        assert!(c.insert(3, "3".into(), 10).is_empty());
        assert_eq!(evicted(c.insert(4, "4".into(), 10)), [3]);
        assert_eq!(c.keys(), [4, 1, 2]);
    }

    #[test]
    fn oversize_item_is_kept_alone() {
        let mut c = cache(30, &[1, 2, 3]);
        assert_eq!(evicted(c.insert(9, "9".into(), 1000)), [1, 2, 3]);
        assert_eq!((c.keys(), c.used_bytes()), (vec![9], 1000));
        assert_eq!(evicted(c.insert(1, "1".into(), 10)), [9]);
        assert_eq!(c.used_bytes(), 10);
    }

    #[test]
    fn shrinking_evicts_down_to_the_newest() {
        let mut c = cache(40, &[1, 2, 3, 4]);
        assert_eq!(evicted(c.set_max_bytes(25)), [1, 2]);
        assert_eq!((c.max_bytes(), c.used_bytes()), (25, 20));
        assert_eq!(evicted(c.set_max_bytes(0)), [3]);
        assert_eq!(c.keys(), [4]);
        assert!(c.set_max_bytes(100).is_empty());
    }

    #[test]
    fn remove_and_clear() {
        let mut c = cache(40, &[1, 2, 3, 4]);
        c.pin(&[2]);
        assert_eq!(c.remove(&3).as_deref(), Some("3"));
        assert_eq!(c.remove(&3), None);
        assert_eq!((c.keys(), c.used_bytes()), (vec![4, 2, 1], 30));
        assert_eq!(evicted(c.clear()), [1, 2, 4]);
        assert!(c.is_empty() && c.keys().is_empty());
        assert_eq!((c.len(), c.used_bytes()), (0, 0));
        assert!(c.clear().is_empty());
        assert!(c.insert(5, "5".into(), 10).is_empty());
        assert_eq!(c.keys(), [5]);
    }

    #[test]
    fn huge_sizes_do_not_overflow() {
        let mut c = LruCache::new(usize::MAX);
        c.insert(1, (), usize::MAX);
        c.insert(2, (), usize::MAX);
        assert_eq!(c.used_bytes(), usize::MAX);
    }

    /// Random operations checked against a plain most-recent-first `Vec`.
    #[test]
    fn matches_naive_model() {
        let mut c = LruCache::new(200);
        let mut model: Vec<(u32, u32, usize)> = Vec::new();
        let mut max = 200;
        let mut pins: Vec<u32> = Vec::new();
        let mut seed = 0x2545_f491_u32;
        let mut rand = |n: u32| {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            seed % n
        };
        for step in 0..20_000 {
            let key = rand(24);
            let mut got = Vec::new();
            let op = rand(10);
            match op {
                0..=4 => {
                    let bytes = rand(50) as usize;
                    got = c.insert(key, step, bytes);
                    model.retain(|e| e.0 != key);
                    model.insert(0, (key, step, bytes));
                }
                5..=6 => {
                    let pos = model.iter().position(|e| e.0 == key);
                    assert_eq!(c.get(&key).copied(), pos.map(|p| model[p].1));
                    if let Some(p) = pos {
                        let e = model.remove(p);
                        model.insert(0, e);
                    }
                }
                7 => {
                    let pos = model.iter().position(|e| e.0 == key);
                    assert_eq!(c.remove(&key), pos.map(|p| model.remove(p).1));
                }
                8 => {
                    pins = (0..rand(4)).map(|_| rand(24)).collect();
                    c.pin(&pins);
                    got = c.set_max_bytes(max);
                }
                _ => {
                    max = rand(400) as usize;
                    got = c.set_max_bytes(max);
                }
            }
            let mut want = Vec::new();
            if !(5..=7).contains(&op) {
                while model.iter().map(|e| e.2).sum::<usize>() > max {
                    let Some(p) = (1..model.len()).rev().find(|&p| !pins.contains(&model[p].0)) else { break };
                    let e = model.remove(p);
                    want.push((e.0, e.1));
                }
            }
            assert_eq!(got, want);
            assert_eq!(c.keys(), model.iter().map(|e| e.0).collect::<Vec<_>>());
            assert_eq!(c.used_bytes(), model.iter().map(|e| e.2).sum::<usize>());
            assert_eq!(c.len(), model.len());
        }
    }
}
