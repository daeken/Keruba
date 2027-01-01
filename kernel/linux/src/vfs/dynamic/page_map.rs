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

// Only files using the contiguous arena/cache need a map. Keep
// groups addressable by inode while packing the maps within each group.
const MAPS_PER_GROUP: usize = u64::BITS as usize;

#[derive(Default)]
struct Group {
    present: u64,
    maps: Vec<Map>,
}

impl Group {
    fn position(&self, inode: usize) -> (u64, usize) {
        let bit = 1 << (inode % MAPS_PER_GROUP);
        (bit, (self.present & (bit - 1)).count_ones() as usize)
    }

    fn get(&self, inode: usize) -> Option<&Map> {
        let (bit, index) = self.position(inode);
        (self.present & bit != 0).then(|| &self.maps[index])
    }

    fn get_mut(&mut self, inode: usize) -> Option<&mut Map> {
        let (bit, index) = self.position(inode);
        (self.present & bit != 0).then(|| &mut self.maps[index])
    }

    fn prepare(&mut self, inode: usize, extra: usize) -> Result<()> {
        let (bit, index) = self.position(inode);
        if self.present & bit != 0 {
            let words = &mut self.maps[index].extra;
            return reserve(words, extra.saturating_sub(words.len()));
        }
        let mut map = Map::default();
        reserve(&mut map.extra, extra)?;
        reserve(&mut self.maps, 1)?;
        self.maps.insert(index, map);
        self.present |= bit;
        Ok(())
    }

    fn remove(&mut self, inode: usize) -> bool {
        let (bit, index) = self.position(inode);
        if self.present & bit == 0 {
            return false;
        }
        self.present &= !bit;
        self.maps.remove(index);
        if self.present == 0 {
            self.maps = Vec::new();
        }
        self.present == 0
    }
}

pub(in crate::vfs) struct Pages(Vec<Group>);

impl Pages {
    pub(in crate::vfs) const EMPTY: Self = Self(Vec::new());

    /// Empty files and symlinks need no initialized-page storage.
    pub(in crate::vfs) fn prepare(&mut self, inode: usize, len: usize) -> Result<()> {
        if len == 0 {
            return Ok(());
        }
        let index = inode / MAPS_PER_GROUP;
        let extra = len.div_ceil(COVER).saturating_sub(1);
        if let Some(group) = self.0.get_mut(index) {
            return group.prepare(inode, extra);
        }
        let mut group = Group::default();
        group.prepare(inode, extra)?;
        let count = index + 1 - self.0.len();
        reserve(&mut self.0, count)?;
        self.0.resize_with(index, Group::default);
        self.0.push(group);
        Ok(())
    }

    fn get(&self, inode: usize) -> Option<&Map> {
        self.0.get(inode / MAPS_PER_GROUP)?.get(inode)
    }

    fn map_mut(&mut self, inode: usize) -> &mut Map {
        self.0[inode / MAPS_PER_GROUP]
            .get_mut(inode)
            .expect("reserved page map")
    }

    fn remove(&mut self, inode: usize) {
        let index = inode / MAPS_PER_GROUP;
        let Some(group) = self.0.get_mut(index) else {
            return;
        };
        if !group.remove(inode) || index + 1 != self.0.len() {
            return;
        }
        let len = self.0[..index]
            .iter()
            .rposition(|group| group.present != 0)
            .map_or(0, |last| last + 1);
        self.0.truncate(len);
        if len == 0 {
            self.0 = Vec::new();
        } else if len <= self.0.capacity() / 2 {
            let mut smaller = Vec::new();
            if smaller.try_reserve_exact(len).is_ok() {
                smaller.append(&mut self.0);
                self.0 = smaller;
            }
        }
    }

    pub(in crate::vfs) fn resize(&mut self, inode: usize, len: usize) {
        if len == 0 {
            self.remove(inode);
            return;
        }
        let map = self.map_mut(inode);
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
        let map = self.map_mut(inode);
        for page in start / PAGE..end.div_ceil(PAGE) {
            let bit = page_bit(page);
            let word = map.word_mut(page);
            *word = (*word & !((if BITS == 2 { 3 } else { 1 }) * bit)) | bit;
        }
    }

    #[cfg(keruba_dynamic_disk)]
    pub(in crate::vfs) fn reserve(&mut self, inode: usize, start: usize, end: usize) {
        if start == end {
            return;
        }
        let map = self.map_mut(inode);
        for page in start / PAGE..end.div_ceil(PAGE) {
            let bit = page_bit(page);
            let word = map.word_mut(page);
            if *word & bit == 0 {
                *word |= bit << 1;
            }
        }
    }

    #[cfg(keruba_dynamic_disk)]
    pub(in crate::vfs) fn initialized(&self, inode: usize, page: usize) -> bool {
        let Some(map) = self.get(inode) else {
            return false;
        };
        let word = match page / PAGES_PER_WORD {
            0 => Some(map.first),
            index => map.extra.get(index - 1).copied(),
        };
        word.is_some_and(|value| value & page_bit(page) != 0)
    }

    pub(in crate::vfs) fn blocks(&self, inode: usize) -> u64 {
        self.get(inode).map_or(0, |map| {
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
        let map = self.get(inode).ok_or(ENXIO)?;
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::vfs::dynamic::tests::fail_after;

    #[test]
    fn distant_page_maps_leave_unmapped_inode_slots_empty_and_reclaim_the_tail() {
        const LOW: usize = 3;
        const HIGH: usize = 1_000_000;
        const DATA: usize = (PAGES_PER_WORD + 1) * PAGE;
        let mut pages = Pages::EMPTY;

        pages.prepare(LOW, PAGE).unwrap();
        pages.resize(LOW, PAGE);
        pages.write(LOW, 0, 1);
        fail_after(0);
        assert_eq!(pages.prepare(HIGH, DATA + 1), Err(super::super::ENOSPC));
        assert_eq!(pages.blocks(LOW), 8);
        assert!(pages.get(HIGH).is_none());

        pages.prepare(HIGH, DATA + 1).unwrap();
        pages.resize(HIGH, DATA + 1);
        pages.write(HIGH, DATA, DATA + 1);
        pages.prepare(HIGH + 1, PAGE).unwrap();
        pages.resize(HIGH + 1, PAGE);
        pages.write(HIGH + 1, 0, 1);
        assert_eq!(pages.blocks(HIGH), 8);
        assert_eq!(pages.seek(HIGH, 0, DATA + 1, true), Ok(DATA as u64));

        let maps: usize = pages.0.iter().map(|group| group.maps.len()).sum();
        assert_eq!(maps, 3);
        assert!(pages.0.capacity() * core::mem::size_of::<Group>() < 1024 * 1024);
        pages.resize(HIGH, 0);
        assert!(pages.get(HIGH).is_none());
        assert_eq!(pages.blocks(HIGH + 1), 8);
        pages.resize(HIGH + 1, 0);
        assert!(pages.0.capacity() <= 2);
        assert_eq!(pages.blocks(LOW), 8);
        pages.resize(LOW, 0);
        assert_eq!(pages.0.capacity(), 0);
    }
}
