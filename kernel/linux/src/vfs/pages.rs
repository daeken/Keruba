//! Track logical data pages independently of the contiguous RAM reservation.
//! Growing a file by truncate reserves and zeroes storage but does not turn
//! holes into data. Any write, including a write of zeros, marks its pages.
use super::{ENXIO, MAX_INODES, Result};
use crate::layout::{MAX_ARCHIVE, PAGE};

const COVER: usize = 64 * PAGE;
// The sum of logical lengths cannot exceed the arena. Each inode can
// contribute at most one partially used word after rounding its length up.
const WORDS: usize = MAX_ARCHIVE.div_ceil(COVER) + MAX_INODES;

const _: () = assert!(WORDS <= u16::MAX as usize);

pub(super) struct Pages {
    bits: [u64; WORDS],
    // Word ranges are packed in inode order. A file's bits move with the
    // range when a lower-numbered file gains or loses a word.
    ends: [u16; MAX_INODES],
}

impl Pages {
    pub(super) const EMPTY: Self = Self {
        bits: [0; WORDS],
        ends: [0; MAX_INODES],
    };
    fn start(&self, inode: usize) -> usize {
        if inode == 0 {
            0
        } else {
            usize::from(self.ends[inode - 1])
        }
    }
    fn words(&self, inode: usize) -> &[u64] {
        &self.bits[self.start(inode)..usize::from(self.ends[inode])]
    }
    /// Call after a successful extent reservation or before reclaim.
    pub(super) fn resize(&mut self, inode: usize, len: usize) {
        let old_end = usize::from(self.ends[inode]);
        let end = self.start(inode) + len.div_ceil(COVER);
        if old_end != end {
            let used = usize::from(self.ends[MAX_INODES - 1]);
            assert!(end + (used - old_end) <= WORDS);
            self.bits.copy_within(old_end..used, end);
            if end > old_end {
                self.bits[old_end..end].fill(0);
            }
            for e in &mut self.ends[inode..] {
                *e = (usize::from(*e) - old_end + end) as u16;
            }
        }
        let kept = len.div_ceil(PAGE) % 64;
        if kept != 0 {
            self.bits[end - 1] &= (1 << kept) - 1;
        }
    }
    pub(super) fn write(&mut self, inode: usize, start: usize, end: usize) {
        if start == end {
            return;
        }
        let base = self.start(inode);
        let words = &mut self.bits[base..usize::from(self.ends[inode])];
        for page in start / PAGE..end.div_ceil(PAGE) {
            words[page / 64] |= 1 << (page % 64);
        }
    }
    #[cfg(feature = "disk")]
    pub(super) fn initialized(&self, inode: usize, page: usize) -> bool {
        self.words(inode)
            .get(page / 64)
            .is_some_and(|w| w & (1 << (page % 64)) != 0)
    }

    pub(super) fn blocks(&self, inode: usize) -> u64 {
        self.words(inode)
            .iter()
            .map(|w| u64::from(w.count_ones()))
            .sum::<u64>()
            * (PAGE / 512) as u64
    }
    pub(super) fn seek(
        &self,
        inode: usize,
        mut at: usize,
        len: usize,
        want_data: bool,
    ) -> Result<u64> {
        if at >= len {
            return Err(ENXIO);
        }
        let words = self.words(inode);
        while at < len {
            let page = at / PAGE;
            let data = words[page / 64] & (1 << (page % 64)) != 0;
            if data == want_data {
                return Ok(at as u64);
            }
            at = (page + 1) * PAGE;
        }
        if want_data {
            Err(ENXIO)
        } else {
            Ok(len as u64)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn word_relocation_preserves_neighbors_and_clears_released_storage() {
        let mut m = Pages::EMPTY;
        m.resize(1, COVER + 1);
        m.write(1, COVER - 1, COVER + 1);
        m.resize(0, COVER);
        m.write(0, 0, COVER);
        m.resize(2, PAGE);
        m.write(2, 1, 3);
        assert_eq!(m.blocks(0), 512);
        assert_eq!(m.blocks(1), 16);
        assert_eq!(m.blocks(2), 8);
        m.resize(0, 0);
        m.resize(1, COVER - PAGE);
        m.resize(1, COVER + PAGE);
        assert_eq!(m.blocks(1), 0);
        assert_eq!(m.blocks(2), 8);
        m.resize(0, COVER);
        assert_eq!(m.blocks(0), 0);
        assert_eq!(m.blocks(2), 8);
        assert_eq!(m.seek(2, 1, PAGE, false), Ok(PAGE as u64));
    }

    #[test]
    fn arena_bound_covers_one_partial_word_per_inode() {
        let mut m = Pages::EMPTY;
        for i in (0..MAX_INODES).rev() {
            let len = if i == 1 {
                MAX_ARCHIVE - (MAX_INODES - 1)
            } else {
                1
            };
            m.resize(i, len);
            m.write(i, 0, len);
        }
        assert_eq!(usize::from(m.ends[MAX_INODES - 1]), WORDS - 1);
        assert_eq!(m.blocks(1), (MAX_ARCHIVE / 512) as u64);
        assert!(
            (0..MAX_INODES)
                .filter(|i| *i != 1)
                .all(|i| m.blocks(i) == 8)
        );
    }
}
