//! Bounded, generation-checked resources owned by CPU 0. Keys are indices,
//! not owning references. Each live task that holds a key accounts for one
//! reference, independently of where it is scheduled.
use core::{
    marker::PhantomData,
    ops::{Index, IndexMut},
};

use crate::TASKS;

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

struct Entry<T> {
    generation: u64,
    refs: usize,
    value: Option<T>,
}
pub(crate) struct Pool<T> {
    entries: [Entry<T>; TASKS],
}
impl<T> Pool<T> {
    pub const fn new() -> Self {
        Self {
            entries: [const {
                Entry {
                    generation: 0,
                    refs: 0,
                    value: None,
                }
            }; TASKS],
        }
    }

    /// Preflight before a fork or other operation with external side effects.
    /// No intervening allocation from the same pool is permitted before put.
    pub fn vacant(&self) -> Result<Key<T>, i32> {
        self.entries
            .iter()
            .enumerate()
            .find_map(|(slot, item)| {
                if item.refs != 0 {
                    return None;
                }
                Some(Key {
                    slot,
                    generation: item.generation.checked_add(1)?,
                    kind: PhantomData,
                })
            })
            .ok_or(11)
    }

    pub fn put(&mut self, key: Key<T>, value: T) -> Key<T> {
        let item = &mut self.entries[key.slot];
        assert!(item.refs == 0 && item.value.is_none());
        assert_eq!(item.generation.checked_add(1), Some(key.generation));
        item.generation = key.generation;
        item.refs = 1;
        item.value = Some(value);
        key
    }

    pub fn get(&self, key: Key<T>) -> Option<&T> {
        let item = self.entries.get(key.slot)?;
        if item.generation != key.generation {
            return None;
        }
        item.value.as_ref()
    }

    fn entry_mut(&mut self, key: Key<T>) -> &mut Entry<T> {
        let item = &mut self.entries[key.slot];
        assert!(item.generation == key.generation && item.refs > 0);
        item
    }

    pub fn refs(&self, key: Key<T>) -> usize {
        let item = &self.entries[key.slot];
        assert!(item.generation == key.generation && item.refs > 0);
        item.refs
    }

    #[cfg(test)]
    pub fn share(&mut self, key: Key<T>) -> Key<T> {
        let item = self.entry_mut(key);
        assert!(item.refs < TASKS);
        item.refs += 1;
        key
    }

    pub fn release(&mut self, key: Key<T>) -> Option<T> {
        let item = self.entry_mut(key);
        item.refs -= 1;
        if item.refs == 0 {
            Some(item.value.take().expect("last reference"))
        } else {
            None
        }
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
        for item in &mut pool.entries {
            item.generation = u64::MAX;
        }
        assert_eq!(pool.vacant().err(), Some(11));
    }
}
