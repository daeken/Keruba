//! Buddy allocation for a power-of-two window of virtual pages.

pub(super) const MAX_PAGES: usize = 1 << 26;
const OCCUPIED: u8 = u8::MAX;

/// One byte for each node of the complete buddy tree.
pub(crate) fn storage(pages: usize) -> Option<usize> {
    if !pages.is_power_of_two() || pages > MAX_PAGES {
        return None;
    }
    Some(2 * pages - 1)
}

fn level_for(pages: usize, align_pages: usize) -> Option<u8> {
    if pages == 0 || !align_pages.is_power_of_two() {
        return None;
    }
    let block = pages.max(align_pages).checked_next_power_of_two()?;
    Some(block.trailing_zeros() as u8 + 1)
}

fn block_pages(level: u8) -> usize {
    1 << (level - 1)
}

pub(crate) struct Buddy {
    // Each byte is OCCUPIED for a block allocated as a whole, or the
    // largest free level below that node (zero when no space remains).
    // Level one represents a single page. Only split nodes have live children.
    nodes: &'static mut [u8],
    root_level: u8,
    free_pages: usize,
}

impl Buddy {
    pub(crate) fn new(bytes: &'static mut [u8], pages: usize) -> Option<Self> {
        let nodes = bytes.get_mut(..storage(pages)?)?;
        let root_level = pages.trailing_zeros() as u8 + 1;
        nodes[0] = root_level;
        Some(Self {
            nodes,
            root_level,
            free_pages: pages,
        })
    }

    fn largest_free(&self, node: usize) -> u8 {
        match self.nodes[node] {
            OCCUPIED => 0,
            level => level,
        }
    }

    fn refresh_ancestors(&mut self, mut node: usize, mut level: u8) {
        while node != 0 {
            node = (node - 1) / 2;
            let left = self.largest_free(2 * node + 1);
            let right = self.largest_free(2 * node + 2);
            self.nodes[node] = if left == level && right == level {
                level + 1
            } else {
                left.max(right)
            };
            level += 1;
        }
    }

    /// Reserve the lowest aligned buddy slot that fits the request.
    pub(crate) fn alloc(&mut self, pages: usize, align_pages: usize) -> Option<usize> {
        self.alloc_reserving(pages, align_pages, 0)
    }

    /// Allocate while leaving at least reserve pages usable as single slots.
    pub(crate) fn alloc_reserving(
        &mut self,
        pages: usize,
        align_pages: usize,
        reserve: usize,
    ) -> Option<usize> {
        let wanted = level_for(pages, align_pages)?;
        if self.largest_free(0) < wanted
            || self.free_pages.saturating_sub(reserve) < block_pages(wanted)
        {
            return None;
        }

        let mut node = 0;
        let mut offset = 0;
        let mut level = self.root_level;
        while level > wanted {
            let left = 2 * node + 1;
            let right = left + 1;
            let unsplit = self.nodes[node] == level;
            level -= 1;
            if unsplit {
                self.nodes[left] = level;
                self.nodes[right] = level;
            }
            if self.largest_free(left) >= wanted {
                node = left;
            } else {
                node = right;
                offset += block_pages(level);
            }
        }

        self.nodes[node] = OCCUPIED;
        self.free_pages -= block_pages(wanted);
        self.refresh_ancestors(node, level);
        Some(offset)
    }

    /// Release the allocated buddy slot at exactly this offset and rounded size.
    pub(crate) fn free(&mut self, offset: usize, pages: usize, align_pages: usize) -> bool {
        let Some(wanted) = level_for(pages, align_pages) else {
            return false;
        };
        if wanted > self.root_level
            || offset >= block_pages(self.root_level)
            || offset % block_pages(wanted) != 0
        {
            return false;
        }

        let mut node = 0;
        let mut level = self.root_level;
        while level > wanted {
            let state = self.nodes[node];
            if state == OCCUPIED || state == level {
                return false;
            }
            level -= 1;
            let right = offset & block_pages(level) != 0;
            node = 2 * node + 1 + usize::from(right);
        }
        if self.nodes[node] != OCCUPIED {
            return false;
        }

        self.nodes[node] = wanted;
        self.free_pages += block_pages(wanted);
        self.refresh_ancestors(node, wanted);
        true
    }
}

#[cfg(test)]
mod tests {
    extern crate std;

    use super::{Buddy, MAX_PAGES, OCCUPIED, storage};
    use std::boxed::Box;
    use std::vec::Vec;

    fn bytes(size: usize) -> &'static mut [u8] {
        Box::leak(std::vec![OCCUPIED; size].into_boxed_slice())
    }

    fn buddy(pages: usize) -> Buddy {
        Buddy::new(bytes(storage(pages).unwrap()), pages).unwrap()
    }

    #[test]
    fn storage_bounds_and_single_page_window() {
        assert_eq!(storage(0), None);
        assert_eq!(storage(3), None);
        assert_eq!(storage(usize::MAX), None);
        assert_eq!(storage(MAX_PAGES), Some(2 * MAX_PAGES - 1));
        assert_eq!(storage(2 * MAX_PAGES), None);
        assert!(Buddy::new(bytes(14), 8).is_none());

        let mut buddy = buddy(1);
        assert_eq!(buddy.alloc(1, 2), None);
        assert_eq!(buddy.alloc(1, 1), Some(0));
        assert_eq!(buddy.alloc(1, 1), None);
        assert!(buddy.free(0, 1, 1));
        assert!(!buddy.free(0, 1, 1));
        assert_eq!(buddy.alloc(1, 1), Some(0));
    }

    #[test]
    fn rounds_slots_and_coalesces_with_free_buddies() {
        let mut buddy = buddy(16);
        assert_eq!(buddy.alloc(3, 8), Some(0));
        assert_eq!(buddy.alloc(3, 2), Some(8));
        assert_eq!(buddy.alloc(1, 1), Some(12));
        assert_eq!(buddy.alloc(2, 2), Some(14));
        assert_eq!(buddy.alloc(2, 2), None);
        assert_eq!(buddy.alloc(1, 1), Some(13));
        assert_eq!(buddy.alloc(1, 1), None);

        assert!(buddy.free(8, 3, 2));
        assert!(buddy.free(13, 1, 1));
        assert!(buddy.free(14, 2, 2));
        assert_eq!(buddy.alloc(8, 1), None);
        assert!(buddy.free(12, 1, 1));
        assert_eq!(buddy.alloc(8, 1), Some(8));
        assert!(buddy.free(0, 3, 8));
        assert!(buddy.free(8, 8, 1));
        assert_eq!(buddy.alloc(16, 16), Some(0));
    }

    #[test]
    fn reserved_pages_stay_available_to_single_page_allocations() {
        let mut buddy = buddy(16);
        assert_eq!(buddy.alloc_reserving(6, 1, 5), Some(0));
        let before = buddy.nodes.to_vec();
        assert_eq!(buddy.alloc_reserving(3, 1, 5), None);
        assert_eq!(buddy.alloc_reserving(1, 4, 5), None);
        assert_eq!(buddy.nodes, before.as_slice());
        assert_eq!(buddy.free_pages, 8);

        assert_eq!(buddy.alloc_reserving(2, 2, 5), Some(8));
        assert_eq!(buddy.alloc_reserving(1, 1, 5), Some(10));
        assert_eq!(buddy.alloc_reserving(1, 1, 5), None);
        for offset in 11..16 {
            assert_eq!(buddy.alloc(1, 1), Some(offset));
        }
        assert_eq!(buddy.alloc(1, 1), None);
        for offset in 11..16 {
            assert!(buddy.free(offset, 1, 1));
        }
        assert_eq!(buddy.alloc_reserving(1, 1, 5), None);
        assert!(buddy.free(0, 6, 1));
        assert_eq!(buddy.alloc_reserving(8, 1, 5), Some(0));
    }

    #[test]
    fn invalid_requests_do_not_change_tree() {
        let mut buddy = buddy(16);
        assert_eq!(buddy.alloc(7, 1), Some(0));
        let before = buddy.nodes.to_vec();
        let free_pages = buddy.free_pages;
        assert_eq!(buddy.alloc(0, 1), None);
        assert_eq!(buddy.alloc(1, 0), None);
        assert_eq!(buddy.alloc(1, 3), None);
        assert_eq!(buddy.alloc(usize::MAX, 1), None);
        assert_eq!(buddy.alloc(9, 1), None);

        assert!(!buddy.free(0, 0, 1));
        assert!(!buddy.free(0, 7, 0));
        assert!(!buddy.free(0, 7, 3));
        assert!(!buddy.free(0, 4, 1));
        assert!(!buddy.free(0, 16, 1));
        assert!(!buddy.free(4, 4, 1));
        assert!(!buddy.free(7, 7, 1));
        assert!(!buddy.free(8, 1, 1));
        assert!(!buddy.free(16, 1, 1));
        assert!(!buddy.free(usize::MAX, 1, 1));
        assert_eq!(buddy.nodes, before.as_slice());
        assert_eq!(buddy.free_pages, free_pages);

        assert!(buddy.free(0, 7, 1));
        assert!(!buddy.free(0, 7, 1));
        assert_eq!(buddy.alloc(16, 1), Some(0));
    }

    fn sample(seed: &mut u32) -> usize {
        *seed ^= *seed << 13;
        *seed ^= *seed >> 17;
        *seed ^= *seed << 5;
        *seed as usize
    }

    #[test]
    fn fragmented_allocations_match_lowest_free_slot() {
        const PAGES: usize = 128;
        let mut buddy = buddy(PAGES);
        let mut busy = [false; PAGES];
        let mut live: Vec<(usize, usize, usize)> = Vec::new();
        let mut seed = 47;

        for _ in 0..5000 {
            let value = sample(&mut seed);
            if value % 5 < 2 && !live.is_empty() {
                let index = sample(&mut seed) % live.len();
                let (offset, pages, align_pages) = live.swap_remove(index);
                let slot = pages.max(align_pages).next_power_of_two();
                assert!(buddy.free(offset, pages, align_pages));
                busy[offset..offset + slot].fill(false);
            } else {
                let pages = 1 + sample(&mut seed) % 25;
                let align_pages = 1 << (sample(&mut seed) % 6);
                let slot = pages.max(align_pages).next_power_of_two();
                let expected = (0..PAGES)
                    .step_by(slot)
                    .find(|&offset| busy[offset..offset + slot].iter().all(|&page| !page));
                let allocated = buddy.alloc(pages, align_pages);
                assert_eq!(allocated, expected);
                if let Some(offset) = allocated {
                    busy[offset..offset + slot].fill(true);
                    live.push((offset, pages, align_pages));
                }
            }
        }

        for (offset, pages, align_pages) in live {
            assert!(buddy.free(offset, pages, align_pages));
        }
        assert_eq!(buddy.alloc(PAGES, PAGES), Some(0));
    }
}
