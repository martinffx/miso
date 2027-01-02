//! The Session Cache: what of a Session is held while it is in use. It does no IO and reads no
//! clock: a `get` that finds nothing is its owner's cue to load, and the time is passed in.

use std::collections::HashMap;
use std::hash::Hash;
use std::time::{Duration, Instant};

/// How long an entry is kept after it was last used.
pub const TTL: Duration = Duration::from_secs(60);

#[derive(Clone)]
pub struct SessionCache<K, V> {
    /// Each value with when it was last used.
    held: HashMap<K, (V, Instant)>,
}

impl<K, V> Default for SessionCache<K, V> {
    fn default() -> Self {
        Self {
            held: HashMap::new(),
        }
    }
}

impl<K: Eq + Hash, V> SessionCache<K, V> {
    /// The value under `key`, used at `now`; `None` when it is missing.
    pub fn get(&mut self, key: &K, now: Instant) -> Option<&V> {
        let (value, used) = self.held.get_mut(key)?;
        *used = now;
        Some(value)
    }

    /// Whether `key` is held. Asking is not a use.
    pub fn contains(&self, key: &K) -> bool {
        self.held.contains_key(key)
    }

    pub fn insert(&mut self, key: K, value: V, now: Instant) {
        self.held.insert(key, (value, now));
    }

    pub fn remove(&mut self, key: &K) {
        self.held.remove(key);
    }

    /// Drops what has not been used for the TTL.
    pub fn drop_unused(&mut self, now: Instant) {
        self.held
            .retain(|_, (_, used)| now.saturating_duration_since(*used) < TTL);
    }

    /// When `drop_unused` next has something to drop; `None` when nothing is held.
    pub fn next_drop(&self) -> Option<Instant> {
        self.held.values().map(|(_, used)| *used + TTL).min()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn access_resets_the_ttl_and_an_unused_entry_is_dropped() {
        let start = Instant::now();
        let at = |seconds| start + Duration::from_secs(seconds);
        let mut cache = SessionCache::default();
        assert_eq!(cache.next_drop(), None);
        cache.insert("used", 1, at(0));
        cache.insert("unused", 2, at(0));

        assert_eq!(cache.get(&"used", at(40)), Some(&1));
        assert_eq!(cache.next_drop(), Some(at(60)));
        cache.drop_unused(at(60));

        assert_eq!(cache.get(&"unused", at(60)), None);
        assert_eq!(cache.next_drop(), Some(at(100)));
        cache.drop_unused(at(100));
        assert_eq!(cache.next_drop(), None);
    }
}
