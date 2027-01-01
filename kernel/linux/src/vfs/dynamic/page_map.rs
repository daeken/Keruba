//! Initialized page bits for the RAM arena. Keep the common first word
//! inline and allocate additional words before a write or resize commits.
use super::{ENXIO, Result, Vec, reserve};
use crate::layout::PAGE;

const BITS: usize = if cfg!(keruba_dynamic_disk) { 2 } else { 1 };
const PAGES_PER_WORD: usize = u64::BITS as usize / BITS;
const COVER: usize = PAGES_PER_WORD * PAGE;

fn page_bit(page: usize) -> u64 {
    1 << (page % PAGES_PER_WORD * BITS)
}

#[derive(Default)]
struct Map {
    first: u64,
    extra: Vec<u64>,
}

impl Map {
    fn word(&self, page: usize) -> u64 {
        match page / PAGES_PER_WORD {
            0 => self.first,
            index => self.extra[index - 1],
        }
    }

    fn word_mut(&mut self, page: usize) -> &mut u64 {
        match page / PAGES_PER_WORD {
            0 => &mut self.first,
            index => &mut self.extra[index - 1],
        }
    }
}

pub(in crate::vfs) struct Pages(Vec<Map>);

impl Pages {
    pub(in crate::vfs) const EMPTY: Self = Self(Vec::new());

    /// Empty files and symlinks need no initialized-page storage.
    pub(in crate::vfs) fn prepare(&mut self, inode: usize, len: usize) -> Result<()> {
        if len == 0 {
            return Ok(());
        }
        if inode >= self.0.len() {
            let count = inode + 1 - self.0.len();
            reserve(&mut self.0, count)?;
            self.0.resize_with(inode + 1, Map::default);
        }
        let words = &mut self.0[inode].extra;
        let extra = len.div_ceil(COVER).saturating_sub(1);
        reserve(words, extra.saturating_sub(words.len()))
    }

    pub(in crate::vfs) fn resize(&mut self, inode: usize, len: usize) {
        if len == 0 {
            if let Some(map) = self.0.get_mut(inode) {
                *map = Map::default();
            }
            return;
        }
        let map = &mut self.0[inode];
        let pages = len.div_ceil(PAGE);
        let extra = pages.div_ceil(PAGES_PER_WORD) - 1;
        debug_assert!(extra <= map.extra.capacity());
        map.extra.resize(extra, 0);
        let kept = pages % PAGES_PER_WORD * BITS;
        if kept != 0 {
            *map.word_mut(pages - 1) &= (1 << kept) - 1;
        }
    }

    pub(in crate::vfs) fn write(&mut self, inode: usize, start: usize, end: usize) {
        if start == end {
            return;
        }
        let map = &mut self.0[inode];
        for page in start / PAGE..end.div_ceil(PAGE) {
            let bit = page_bit(page);
            let word = map.word_mut(page);
            *word = (*word & !((if BITS == 2 { 3 } else { 1 }) * bit)) | bit;
        }
    }

    #[cfg(keruba_dynamic_disk)]
    pub(in crate::vfs) fn reserve(&mut self, inode: usize, start: usize, end: usize) {
        for page in start / PAGE..end.div_ceil(PAGE) {
            let bit = page_bit(page);
            let word = self.0[inode].word_mut(page);
            if *word & bit == 0 {
                *word |= bit << 1;
            }
        }
    }

    #[cfg(keruba_dynamic_disk)]
    pub(in crate::vfs) fn initialized(&self, inode: usize, page: usize) -> bool {
        let Some(map) = self.0.get(inode) else {
            return false;
        };
        let word = match page / PAGES_PER_WORD {
            0 => Some(map.first),
            index => map.extra.get(index - 1).copied(),
        };
        word.is_some_and(|value| value & page_bit(page) != 0)
    }

    pub(in crate::vfs) fn blocks(&self, inode: usize) -> u64 {
        self.0.get(inode).map_or(0, |map| {
            core::iter::once(map.first)
                .chain(map.extra.iter().copied())
                .map(|word| u64::from(word.count_ones()))
                .sum::<u64>()
                * (PAGE / 512) as u64
        })
    }

    pub(in crate::vfs) fn seek(
        &self,
        inode: usize,
        mut at: usize,
        len: usize,
        want_data: bool,
    ) -> Result<u64> {
        if at >= len {
            return Err(ENXIO);
        }
        let map = &self.0[inode];
        while at < len {
            let page = at / PAGE;
            let data = map.word(page) & page_bit(page) != 0;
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
