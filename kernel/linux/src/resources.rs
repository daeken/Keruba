//! Bounded, generation-checked resources owned by CPU 0. Keys are indices,
//! not owning references. Each live task that holds a key accounts for one
//! reference, independently of where it is scheduled.
use core::{
    marker::PhantomData,
    ops::{Index, IndexMut},
};

use crate::TASKS;

mod lifetime;
use lifetime::Entry;

pub(crate) struct Key<T> {
    slot: usize,
    generation: u64,
    kind: PhantomData<fn() -> T>,
}
impl<T> Key<T> {
    pub const NONE: Self = Self {
        slot: TASKS,
        generation: 0,
        kind: PhantomData,
    };
}
impl<T> Clone for Key<T> {
    fn clone(&self) -> Self {
        *self
    }
}
impl<T> Copy for Key<T> {}
impl<T> PartialEq for Key<T> {
    fn eq(&self, rhs: &Self) -> bool {
        self.slot == rhs.slot && self.generation == rhs.generation
    }
}
impl<T> Eq for Key<T> {}

pub(crate) struct Pool<T> {
    entries: [Entry<T, TASKS>; TASKS],
}
impl<T> Pool<T> {
    pub const fn new() -> Self {
        Self {
            entries: [const { Entry::empty() }; TASKS],
        }
    }

    #[cfg(feature = "diagnostics")]
    pub(crate) fn occupied(&self) -> usize {
        self.entries.iter().filter(|item| item.refs > 0).count()
    }

    /// Every live task has surrendered its key. A zero refcount on its own
    /// is insufficient if the last release left a value behind.
    pub fn assert_drained(&self) {
        assert!(
            self.entries
                .iter()
                .all(|e| e.refs == 0 && e.value.is_none()),
            "live resource after task drain"
        );
    }

    /// Preflight before a fork or other operation with external side effects.
    /// No intervening allocation from the same pool is permitted before put.
    pub fn vacant(&self) -> Result<Key<T>, i32> {
        self.entries
            .iter()
            .enumerate()
            .find_map(|(slot, item)| {
                Some(Key {
                    slot,
                    generation: item.next_generation()?,
                    kind: PhantomData,
                })
            })
            .ok_or(11)
    }

    pub fn put(&mut self, key: Key<T>, value: T) -> Key<T> {
        self.entries[key.slot].put(key.generation, value);
        key
    }

    pub fn get(&self, key: Key<T>) -> Option<&T> {
        self.entries.get(key.slot)?.get(key.generation)
    }

    fn entry_mut(&mut self, key: Key<T>) -> &mut Entry<T, TASKS> {
        let item = &mut self.entries[key.slot];
        assert!(item.live_key(key.generation));
        item
    }

    pub fn refs(&self, key: Key<T>) -> usize {
        let item = &self.entries[key.slot];
        assert!(item.live_key(key.generation));
        item.refs
    }

    pub fn share(&mut self, key: Key<T>) -> Key<T> {
        self.entries[key.slot].share(key.generation);
        key
    }

    pub fn release(&mut self, key: Key<T>) -> Option<T> {
        self.entries[key.slot].release(key.generation)
    }
}

impl<T> Index<Key<T>> for Pool<T> {
    type Output = T;
    fn index(&self, key: Key<T>) -> &T {
        self.get(key).expect("stale resource key")
    }
}
impl<T> IndexMut<Key<T>> for Pool<T> {
    fn index_mut(&mut self, key: Key<T>) -> &mut T {
        self.entry_mut(key).value.as_mut().unwrap()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn last_reference_returns_the_value_and_reuse_rejects_the_old_key() {
        let mut pool = Pool::new();
        let first = pool.put(pool.vacant().unwrap(), 1);
        let sibling = pool.share(first);
        assert_eq!(pool.refs(first), 2);
        pool[first] = 2;
        assert_eq!(pool[sibling], 2);
        assert_eq!(pool.release(first), None);
        assert_eq!(pool.release(sibling), Some(2));
        assert_eq!(pool.get(first), None);
        let next = pool.put(pool.vacant().unwrap(), 3);
        assert_eq!(next.slot, first.slot);
        assert!(first != next);
        assert_eq!(pool.get(first), None);
        assert_eq!(pool.release(next), Some(3));
    }

    #[test]
    fn exhausted_generations_never_wrap() {
        let mut pool = Pool::<u8>::new();
        pool.entries[0].generation = u64::MAX - 1;
        let last = pool.vacant().unwrap();
        assert_eq!((last.slot, last.generation), (0, u64::MAX));
        let last = pool.put(last, 7);
        assert_eq!(pool.release(last), Some(7));
        assert_eq!(pool.vacant().unwrap().slot, 1);
        for item in &mut pool.entries[1..] {
            item.generation = u64::MAX;
        }
        assert_eq!(pool.vacant().err(), Some(11));
    }

    #[test]
    fn every_reference_up_to_the_limit_keeps_the_slot_live() {
        let mut pool = Pool::new();
        let key = pool.put(pool.vacant().unwrap(), 5);
        for refs in 2..=TASKS {
            assert!(pool.share(key) == key);
            assert_eq!(pool.refs(key), refs);
        }
        for refs in (1..TASKS).rev() {
            assert_eq!(pool.release(key), None);
            assert_eq!(pool.refs(key), refs);
            assert_eq!(pool.get(key), Some(&5));
        }
        assert_eq!(pool.release(key), Some(5));
        assert_eq!(pool.get(key), None);
        assert_eq!(pool.get(Key::NONE), None);
    }

    #[test]
    #[should_panic(expected = "self.refs < LIMIT")]
    fn sharing_at_the_limit_is_rejected() {
        let mut pool = Pool::new();
        let key = pool.put(pool.vacant().unwrap(), 5);
        for _ in 1..TASKS {
            pool.share(key);
        }
        pool.share(key);
    }

    #[test]
    #[should_panic(expected = "self.live_key(generation)")]
    fn stale_release_cannot_take_the_replacement() {
        let mut pool = Pool::new();
        let first = pool.put(pool.vacant().unwrap(), 10);
        assert_eq!(pool.release(first), Some(10));
        let second = pool.put(pool.vacant().unwrap(), 11);
        assert_eq!(first.slot, second.slot);
        pool.release(first);
    }
}
