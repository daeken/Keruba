use super::PAGE;
use core::ops::Range;

pub(super) const MAX_RANGES: usize = 64;

#[derive(Debug, Eq, PartialEq)]
pub(super) struct Ranges {
    entries: [Range<usize>; MAX_RANGES],
    len: usize,
}

impl Default for Ranges {
    fn default() -> Self {
        Self {
            entries: [const { 0..0 }; MAX_RANGES],
            len: 0,
        }
    }
}

pub(super) fn covers(outer: &Range<usize>, inner: &Range<usize>) -> bool {
    outer.start <= inner.start && inner.end <= outer.end
}

#[cfg(keruba_xavier)]
pub(super) fn intersects(a: &Range<usize>, b: &Range<usize>) -> bool {
    a.start < b.end && b.start < a.end
}

impl Ranges {
    pub(super) fn as_slice(&self) -> &[Range<usize>] {
        &self.entries[..self.len]
    }

    pub(super) fn bytes(&self) -> usize {
        self.as_slice().iter().map(Range::len).sum()
    }

    pub(super) fn contains(&self, range: &Range<usize>) -> bool {
        self.as_slice().iter().any(|entry| covers(entry, range))
    }

    fn insert(&mut self, index: usize, range: Range<usize>) -> Option<()> {
        self.entries.get_mut(index..=self.len)?.rotate_right(1);
        self.entries[index] = range;
        self.len += 1;
        Some(())
    }

    fn remove(&mut self, index: usize) {
        self.entries[index..self.len].rotate_left(1);
        self.len -= 1;
        self.entries[self.len] = 0..0;
    }

    pub(super) fn add_bank(&mut self, bank: Range<usize>) -> Option<()> {
        if bank.is_empty() {
            return None;
        }
        let index = self
            .as_slice()
            .partition_point(|entry| entry.start < bank.start);
        let previous = index.checked_sub(1).and_then(|i| self.as_slice().get(i));
        let next = self.as_slice().get(index);
        if previous.is_some_and(|entry| entry.end > bank.start)
            || next.is_some_and(|entry| entry.start < bank.end)
        {
            return None;
        }
        let left = previous.is_some_and(|entry| entry.end == bank.start);
        let right = next.is_some_and(|entry| entry.start == bank.end);
        match (left, right) {
            (true, true) => {
                self.entries[index - 1].end = self.entries[index].end;
                self.remove(index);
            }
            (true, false) => self.entries[index - 1].end = bank.end,
            (false, true) => self.entries[index].start = bank.start,
            (false, false) => self.insert(index, bank)?,
        }
        Some(())
    }

    pub(super) fn keep_whole_pages(&mut self) {
        let mut whole = 0;
        for index in 0..self.len {
            let entry = &self.entries[index];
            let pages = entry.start.next_multiple_of(PAGE)..entry.end / PAGE * PAGE;
            if !pages.is_empty() {
                self.entries[whole] = pages;
                whole += 1;
            }
        }
        self.entries[whole..self.len].fill(0..0);
        self.len = whole;
    }

    pub(super) fn subtract(&mut self, cut: &Range<usize>) -> Option<()> {
        let mut index = self
            .as_slice()
            .partition_point(|entry| entry.end <= cut.start);
        while index < self.len && self.entries[index].start < cut.end {
            let entry = self.entries[index].clone();
            if entry.start < cut.start {
                if cut.end < entry.end {
                    // This is the only case that needs a slot. Obtain it
                    // before modifying the existing extent.
                    self.insert(index + 1, cut.end..entry.end)?;
                    self.entries[index].end = cut.start;
                    break;
                }
                self.entries[index].end = cut.start;
                index += 1;
            } else if cut.end < entry.end {
                self.entries[index].start = cut.end;
                break;
            } else {
                self.remove(index);
            }
        }
        Some(())
    }
}
