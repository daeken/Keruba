//! Dense frame IDs for a discontiguous physical RAM map.
use super::MemoryMap;
use crate::layout::PAGE;
use core::ops::Range;

const MAX_BANKS: usize = 64;
const PA_END: u64 = 1 << 40;
const PAGE_BYTES: u64 = PAGE as u64;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct Bank {
    start: u32,
    end: u32,
    first: u32,
}

impl Bank {
    const EMPTY: Self = Self {
        start: 0,
        end: 0,
        first: 0,
    };
}

/// Index every available page, starting at the highest bank. Frame IDs are
/// consecutive and increase with the physical address within each bank.
#[derive(Debug, Eq, PartialEq)]
pub struct FrameMap {
    banks: [Bank; MAX_BANKS],
    count: usize,
    len: u32,
}

impl FrameMap {
    /// Build the index after subtracting boot and kernel metadata ranges.
    /// Physical page zero cannot retain its identity in a PROT_NONE leaf.
    pub fn new(map: &MemoryMap) -> Option<Self> {
        Self::from_ranges(map.ranges())
    }

    /// Build an index from ascending, disjoint physical page ranges.
    pub fn from_ranges(ranges: &[Range<usize>]) -> Option<Self> {
        if ranges.is_empty() || ranges.len() > MAX_BANKS {
            return None;
        }
        let mut banks = [Bank::EMPTY; MAX_BANKS];
        let mut len = 0u32;
        let mut previous = (PA_END / PAGE_BYTES) as u32;
        for (range, bank) in ranges.iter().rev().zip(&mut banks) {
            let start = page_number(range.start as u64)?;
            let end = page_number(range.end as u64)?;
            if start == 0 || start >= end || end > previous {
                return None;
            }
            *bank = Bank {
                start,
                end,
                first: len,
            };
            len = len.checked_add(end - start)?;
            previous = start;
        }
        Some(Self {
            banks,
            count: ranges.len(),
            len,
        })
    }

    /// Total number of indexed frames.
    pub fn len(&self) -> usize {
        self.len as usize
    }

    /// True if no frame can be indexed.
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Physical address of a dense frame ID.
    pub fn address(&self, frame: usize) -> Option<u64> {
        let frame = u32::try_from(frame).ok()?;
        if frame >= self.len {
            return None;
        }
        let highest = &self.banks[0];
        let bank = if frame < highest.end - highest.start {
            highest
        } else {
            let banks = &self.banks[..self.count];
            let next = banks.partition_point(|bank| bank.first <= frame);
            &banks[next - 1]
        };
        let page = bank.start + (frame - bank.first);
        Some(u64::from(page) * PAGE_BYTES)
    }

    /// Dense frame ID for an aligned physical address in available RAM.
    pub fn frame(&self, pa: u64) -> Option<usize> {
        let page = page_number(pa)?;
        let highest = &self.banks[0];
        let bank = if page >= highest.start {
            highest
        } else {
            let banks = &self.banks[..self.count];
            banks.get(banks.partition_point(|bank| bank.start > page))?
        };
        if page >= bank.end {
            return None;
        }
        Some((bank.first + page - bank.start) as usize)
    }
}

fn page_number(pa: u64) -> Option<u32> {
    (pa <= PA_END && pa.is_multiple_of(PAGE_BYTES)).then_some((pa / PAGE_BYTES) as u32)
}

#[cfg(all(test, keruba_xavier))]
#[path = "frames_fixture.rs"]
mod fixture;

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(keruba_xavier)]
    use crate::xavier::memory_map;

    #[cfg(keruba_xavier)]
    #[test]
    fn map_starts_in_the_highest_bank_and_excludes_reserved_pages() {
        let blob = fixture::blob();
        let mut map = memory_map(&blob, 0x8300_0000, 0x9100_0000).unwrap();
        map.reserve(0x1_0000_2000..0x1_0000_3000).unwrap();
        let frames = FrameMap::new(&map).unwrap();
        assert_eq!(frames.len() * PAGE, map.usable_bytes());
        assert!(!frames.is_empty());
        let pages = map
            .ranges()
            .iter()
            .rev()
            .flat_map(|span| span.clone().step_by(PAGE));
        for (frame, pa) in pages.enumerate() {
            assert_eq!(frames.address(frame), Some(pa as u64));
            assert_eq!(frames.frame(pa as u64), Some(frame));
            assert_eq!(frames.frame(pa as u64 + 1), None);
        }
        assert_eq!(frames.address(0), Some(PA_END - 2 * PAGE_BYTES));
        assert_eq!(frames.address(1), Some(PA_END - PAGE_BYTES));
        assert_eq!(frames.address(2), Some(0x1_0000_3000));
        for pa in [
            0,
            0x8000_0000,
            0x83e0_0000,
            0x9100_0000,
            0x9300_0000,
            0x1_0000_2000,
            0x1_0000_4000,
            PA_END,
            u64::MAX,
        ] {
            assert_eq!(frames.frame(pa), None, "{pa:#x}");
        }
        for frame in [frames.len(), frames.len() + 1, usize::MAX] {
            assert_eq!(frames.address(frame), None);
        }
    }

    #[test]
    fn reject_invalid_banks_and_fit_the_full_domain() {
        let pa_end = PA_END as usize;
        for ranges in [
            &[][..],
            &[Range {
                start: 0x2000,
                end: 0x1000,
            }],
            &[0..PAGE],
            &[0x1001..0x5000],
            &[0x1000..0x5001],
            &[0x2000..0x5000, 0x4000..0x6000],
            &[0x5000..0x6000, 0x2000..0x3000],
            &[pa_end - PAGE..pa_end + PAGE],
        ] {
            assert!(FrameMap::from_ranges(ranges).is_none(), "{ranges:?}");
        }
        let map = FrameMap::from_ranges(&[PAGE..pa_end]).unwrap();
        assert_eq!(map.len(), pa_end / PAGE - 1);
        assert_eq!(map.address(map.len() - 1), Some(PA_END - PAGE_BYTES));
        assert_eq!(map.frame(PA_END - PAGE_BYTES), Some(map.len() - 1));
        assert_eq!(map.frame(PA_END), None);
        assert_eq!(map.frame(PAGE_BYTES), Some(0));
        assert_eq!(map.frame(0), None);
    }
}
