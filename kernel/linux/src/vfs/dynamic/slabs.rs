//! Stable slot numbers with independently reclaimable backing allocations.
use super::*;
use core::mem;

pub(super) const SLOTS: usize = 128;

enum Slot<T> {
    Vacant(Link),
    Occupied(T),
}

struct Slab<T> {
    slots: Vec<Slot<T>>,
    free: Link,
    next_open: Link,
    occupied: usize,
}

impl<T> Slab<T> {
    const EMPTY: Self = Self {
        slots: Vec::new(),
        free: None,
        next_open: None,
        occupied: 0,
    };
}

pub(super) struct Slabs<T> {
    slabs: Vec<Slab<T>>,
    // One past the highest slab with an occupied slot.
    live_end: usize,
    // Each slab with room appears once. Full slabs are added when
    // removing a value first opens a slot.
    open: Link,
}

impl<T> Slabs<T> {
    pub(super) const EMPTY: Self = Self {
        slabs: Vec::new(),
        live_end: 0,
        open: None,
    };

    pub(super) fn reserve_slot(&mut self) -> Result<usize> {
        let slab = if let Some(slab) = slot(self.open) {
            slab
        } else {
            let slab = self.slabs.len();
            if slab >= usize::MAX / SLOTS {
                return Err(ENOSPC);
            }
            reserve(&mut self.slabs, 1)?;
            self.slabs.push(Slab::EMPTY);
            self.open = link(slab);
            slab
        };
        let page = &mut self.slabs[slab];
        let offset = if let Some(offset) = slot(page.free) {
            offset
        } else {
            reserve(&mut page.slots, 1)?;
            page.slots.len()
        };
        Ok(slab * SLOTS + offset)
    }

    pub(super) fn insert(&mut self, index: usize, value: T) {
        let slab = index / SLOTS;
        let offset = index % SLOTS;
        let page = &mut self.slabs[slab];
        debug_assert_eq!(slot(self.open), Some(slab));
        if let Some(free) = slot(page.free) {
            debug_assert_eq!(free, offset);
            let Slot::Vacant(next) = mem::replace(&mut page.slots[offset], Slot::Occupied(value))
            else {
                unreachable!("free slot");
            };
            page.free = next;
        } else {
            debug_assert_eq!(page.slots.len(), offset);
            debug_assert!(page.slots.capacity() > offset);
            page.slots.push(Slot::Occupied(value));
        }
        page.occupied += 1;
        self.live_end = self.live_end.max(slab + 1);
        if page.occupied == SLOTS {
            self.open = page.next_open.take();
        }
    }

    pub(super) fn remove(&mut self, index: usize) -> T {
        let slab = index / SLOTS;
        let offset = index % SLOTS;
        let page = &mut self.slabs[slab];
        let Slot::Occupied(value) = mem::replace(&mut page.slots[offset], Slot::Vacant(page.free))
        else {
            unreachable!("occupied slot");
        };
        page.free = link(offset);
        if page.occupied == SLOTS {
            page.next_open = self.open;
            self.open = link(slab);
        }
        page.occupied -= 1;
        if page.occupied == 0 {
            page.slots = Vec::new();
            page.free = None;
            if slab + 1 == self.live_end {
                self.live_end = self.slabs[..slab]
                    .iter()
                    .rposition(|page| page.occupied != 0)
                    .map_or(0, |last| last + 1);
                if self.live_end == 0 {
                    *self = Self::EMPTY;
                } else if self.live_end <= self.slabs.len() / 2 {
                    self.trim_tail();
                }
            }
        }
        value
    }

    fn trim_tail(&mut self) {
        // Keep the existing vacancy order and unlink descriptors that
        // will disappear. No live slot changes its number.
        let mut next = self.open.take();
        let mut last: Option<usize> = None;
        while let Some(slab) = slot(next) {
            next = self.slabs[slab].next_open.take();
            if slab >= self.live_end {
                continue;
            }
            if let Some(previous) = last {
                self.slabs[previous].next_open = link(slab);
            } else {
                self.open = link(slab);
            }
            last = Some(slab);
        }
        self.slabs.truncate(self.live_end);
        // Compact on a best-effort basis. Unlink must succeed under
        // pressure even when the smaller descriptor allocation cannot fit.
        if self.live_end <= self.slabs.capacity() / 2 {
            let mut smaller = Vec::new();
            if smaller.try_reserve_exact(self.live_end).is_ok() {
                smaller.append(&mut self.slabs);
                self.slabs = smaller;
            }
        }
    }

    pub(super) fn get(&self, index: usize) -> Option<&T> {
        match self.slabs.get(index / SLOTS)?.slots.get(index % SLOTS)? {
            Slot::Occupied(value) => Some(value),
            Slot::Vacant(_) => None,
        }
    }

    pub(super) fn get_mut(&mut self, index: usize) -> Option<&mut T> {
        match self
            .slabs
            .get_mut(index / SLOTS)?
            .slots
            .get_mut(index % SLOTS)?
        {
            Slot::Occupied(value) => Some(value),
            Slot::Vacant(_) => None,
        }
    }

    pub(super) fn iter(&self) -> impl Iterator<Item = &T> {
        self.indexed().map(|(_, item)| item)
    }

    pub(super) fn indexed(&self) -> impl Iterator<Item = (usize, &T)> {
        self.slabs
            .iter()
            .enumerate()
            .flat_map(|(slab_index, slab)| {
                slab.slots
                    .iter()
                    .enumerate()
                    .filter_map(move |(offset, slot)| match slot {
                        Slot::Occupied(value) => Some((slab_index * SLOTS + offset, value)),
                        Slot::Vacant(_) => None,
                    })
            })
    }

    #[cfg(keruba_dynamic_disk)]
    pub(super) fn index_bound(&self) -> usize {
        self.slabs.len() * SLOTS
    }

    #[cfg(test)]
    pub(super) fn allocated_slabs(&self) -> usize {
        self.slabs.capacity()
    }

    #[cfg(test)]
    pub(super) fn allocated_slots(&self) -> usize {
        self.slabs.iter().map(|slab| slab.slots.capacity()).sum()
    }
}

impl<T> Index<usize> for Slabs<T> {
    type Output = T;

    fn index(&self, index: usize) -> &T {
        self.get(index).expect("occupied slot")
    }
}

impl<T> IndexMut<usize> for Slabs<T> {
    fn index_mut(&mut self, index: usize) -> &mut T {
        self.get_mut(index).expect("occupied slot")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn discarding_the_tail_preserves_live_indices_and_the_open_list() {
        const COUNT: usize = 1_000_000;
        let mut slots = Slabs::EMPTY;
        for index in 0..COUNT {
            assert_eq!(slots.reserve_slot(), Ok(index));
            slots.insert(index, index);
        }
        assert!(slots.allocated_slabs() >= COUNT.div_ceil(SLOTS));
        for index in 1..COUNT {
            assert_eq!(slots.remove(index), index);
        }
        assert_eq!(slots.get(0), Some(&0));
        assert!(slots.allocated_slabs() <= 2);
        assert!(slots.allocated_slots() <= SLOTS);

        let reused = slots.reserve_slot().unwrap();
        assert!((1..SLOTS).contains(&reused));
        slots.insert(reused, COUNT);
        assert_eq!(slots.remove(reused), COUNT);
        assert_eq!(slots.remove(0), 0);
        assert_eq!(slots.allocated_slots(), 0);
        assert_eq!(slots.allocated_slabs(), 0);
        assert_eq!(slots.reserve_slot(), Ok(0));
    }
}
