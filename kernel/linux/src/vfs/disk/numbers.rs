//! A volume can have millions of free inode numbers. Only allocate a full
//! lookup page for a range that actually contains a live inode. Slot
//! publication and last close must not need to allocate.
use super::{ENOSPC, FIRST_INO, Result, dynamic};
use core::num::NonZeroUsize;
use dynamic::vec::Vec;

const SLOTS: usize = 4096 / size_of::<Option<NonZeroUsize>>();

#[derive(Default)]
struct Page {
    slots: Vec<Option<NonZeroUsize>>,
    live: usize,
    first_free: usize,
}

impl Page {
    fn prepare(&mut self, count: usize) -> Result<()> {
        if self.slots.is_empty() {
            dynamic::reserve(&mut self.slots, count)?;
            self.slots.resize(count, None);
        }
        Ok(())
    }

    fn first(&self, start: usize, end: usize) -> Option<usize> {
        let low = self.first_free.max(start);
        if low >= end {
            return None;
        }
        if self.slots.is_empty() || low == self.first_free {
            return Some(low);
        }
        (low..end).find(|&i| self.slots[i].is_none())
    }

    fn insert(&mut self, at: usize, index: usize) {
        assert!(self.slots[at].is_none());
        self.slots[at] = NonZeroUsize::new(index + 1);
        self.live += 1;
        if at == self.first_free {
            while self.slots.get(self.first_free).is_some_and(Option::is_some) {
                self.first_free += 1;
            }
        }
    }

    fn release(&mut self, at: usize, index: usize) {
        if self.slots.get(at).copied().flatten() != NonZeroUsize::new(index + 1) {
            return;
        }
        self.slots[at] = None;
        self.live -= 1;
        self.first_free = self.first_free.min(at);
        if self.live == 0 {
            *self = Self::default();
        }
    }
}

#[derive(Default)]
pub(super) struct DiskNumbers {
    pages: Vec<Page>,
    count: usize,
}

impl DiskNumbers {
    pub(super) fn init(&mut self, count: u32) -> Result<()> {
        let len = (count as usize).div_ceil(SLOTS);
        dynamic::reserve(&mut self.pages, len)?;
        self.pages.resize_with(len, Page::default);
        self.count = count as usize;
        Ok(())
    }

    pub(super) fn lookup(&self, ino: u32) -> Option<usize> {
        let i = ino as usize - 1;
        self.pages[i / SLOTS]
            .slots
            .get(i % SLOTS)?
            .map(|slot| slot.get() - 1)
    }

    fn first(&self, mut i: usize, end: usize) -> Option<usize> {
        while i < end {
            let base = i / SLOTS * SLOTS;
            let stop = (base + SLOTS).min(end);
            if let Some(found) = self.pages[i / SLOTS].first(i - base, stop - base) {
                return Some(base + found);
            }
            i = stop;
        }
        None
    }

    fn prepare(&mut self, i: usize) -> Result<()> {
        let base = i / SLOTS * SLOTS;
        self.pages[i / SLOTS].prepare((self.count - base).min(SLOTS))
    }

    pub(super) fn reserve(&mut self, first: u32) -> Result<u32> {
        let start = first as usize - 1;
        let i = self
            .first(start, self.count)
            .or_else(|| self.first(FIRST_INO as usize - 1, start))
            .ok_or(ENOSPC)?;
        self.prepare(i)?;
        Ok(i as u32 + 1)
    }

    pub(super) fn import(&mut self, ino: u32, index: usize) -> Result<()> {
        self.prepare(ino as usize - 1)?;
        self.insert(ino, index);
        Ok(())
    }

    pub(super) fn insert(&mut self, ino: u32, index: usize) {
        let i = ino as usize - 1;
        self.pages[i / SLOTS].insert(i % SLOTS, index);
    }

    pub(super) fn release(&mut self, ino: u32, index: usize) {
        let i = ino as usize - 1;
        self.pages[i / SLOTS].release(i % SLOTS, index);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_groups_need_no_slots_and_last_close_frees_the_leaf() {
        let mut numbers = DiskNumbers::default();
        let last = (1 << 21) - 9;
        numbers.init(last).unwrap();
        assert!(numbers.pages.iter().all(|page| page.slots.is_empty()));
        numbers.import(last, 70000).unwrap();
        assert_eq!(numbers.lookup(last), Some(70000));
        assert_eq!(numbers.lookup(last - 1), None);
        assert_eq!(
            numbers.pages.iter().filter(|page| page.live != 0).count(),
            1
        );
        assert_eq!(numbers.reserve(last), Ok(FIRST_INO));
        numbers.insert(FIRST_INO, 1);
        numbers.release(last, 1);
        assert_eq!(numbers.lookup(last), Some(70000));
        numbers.release(last, 70000);
        assert!(numbers.pages.last().unwrap().slots.is_empty());
        assert_eq!(numbers.reserve(last), Ok(last));
    }

    #[test]
    fn preferred_numbers_wrap_and_partial_pages_stop_at_the_end() {
        let mut numbers = DiskNumbers::default();
        let last = SLOTS as u32 * 2 + 5;
        numbers.init(last).unwrap();
        let first = SLOTS as u32 + 1;
        for n in (first..=last).chain(FIRST_INO..first) {
            assert_eq!(numbers.reserve(first), Ok(n));
            numbers.insert(n, n as usize);
        }
        assert_eq!(numbers.reserve(first), Err(ENOSPC));
        numbers.release(last, last as usize);
        assert_eq!(numbers.reserve(first), Ok(last));
        numbers.insert(last, 2);
        numbers.release(first - 1, first as usize - 1);
        assert_eq!(numbers.reserve(first), Ok(first - 1));
    }
}
