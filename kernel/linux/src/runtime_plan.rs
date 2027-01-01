//! Size the permanent CPU 0 workspace from usable memory. Find the smallest
//! number of 2 MiB reservations covering the remaining pages' bookkeeping.
//! Physical ranges cover addresses below 1 TiB. The kernel heap has a
//! separate virtual window of at most 256 GiB. Its size never limits the
//! frame IDs usable by processes. A scattered physical reservation can
//! still be mapped contiguously in the 32 GiB metadata window.
use super::{PAGE, retirement::Record, runtime_frames::MAX_FRAMES, virtual_buddy};

pub(super) const BLOCK: usize = 512 * PAGE;
pub(super) const ROOT_SPAN: usize = 512 * BLOCK;
pub(super) const MAX_METADATA_DIRS: usize = 32;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Plan {
    pub frames: usize,
    pub heap_pages: usize,
    pub directories: usize,
    pub leaves: usize,
    pub buddy_bytes: usize,
    pub bytes: usize,
}

fn rounded(bytes: usize) -> Option<usize> {
    bytes.checked_next_multiple_of(PAGE)
}

impl Plan {
    fn for_frames(frames: usize, permanent: usize) -> Option<Self> {
        if !(1..=MAX_FRAMES).contains(&frames) {
            return None;
        }
        // Keep the usual rounding headroom on small machines. A full heap
        // aperture does not prevent a process from using other free frames.
        let heap_pages = (2 * frames.next_power_of_two()).min(virtual_buddy::MAX_PAGES);
        let buddy_bytes = virtual_buddy::storage(heap_pages)?;
        let leaves = heap_pages.div_ceil(512);
        let directories = leaves.div_ceil(512);
        let mut bytes = rounded(permanent)?;
        for size in [
            frames.checked_mul(size_of::<Record>())?,
            frames.checked_mul(size_of::<u32>())?, // pool state
            frames.checked_mul(size_of::<u32>())?, // shared alias counts
            frames.checked_mul(size_of::<u64>())?, // shared lease identities
            buddy_bytes,
            leaves.checked_mul(PAGE)?,
            directories.checked_mul(PAGE)?,
        ] {
            bytes = bytes.checked_add(rounded(size)?)?;
        }
        Some(Self {
            frames,
            heap_pages,
            directories,
            leaves,
            buddy_bytes,
            bytes,
        })
    }

    pub(super) fn new(usable: usize, permanent: usize) -> Option<Self> {
        // The physical domain includes page zero, which the pool excludes.
        if !usable.is_multiple_of(PAGE) || usable <= BLOCK || usable / PAGE > MAX_FRAMES + 1 {
            return None;
        }
        let mut low = 1;
        let mut high = ((usable - 1) / BLOCK).min(MAX_METADATA_DIRS * 512);
        while low < high {
            let middle = low + (high - low) / 2;
            let remaining = (usable - middle * BLOCK) / PAGE;
            if Self::for_frames(remaining, permanent)?.bytes <= middle * BLOCK {
                high = middle;
            } else {
                low = middle + 1;
            }
        }
        let mut plan = Self::for_frames((usable - low * BLOCK) / PAGE, permanent)?;
        if plan.bytes > low * BLOCK {
            return None;
        }
        plan.bytes = low * BLOCK;
        Some(plan)
    }

    pub(super) fn heap_is_capped(&self) -> bool {
        self.heap_pages < 2 * self.frames
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn workspace_is_minimal_and_accounts_for_every_page() {
        for mib in [
            64usize, 512, 768, 1999, 3072, 4097, 6144, 31_381, 32_768, 65_536, 131_072, 131_073,
            204_800, 524_288, 1_048_576,
        ] {
            for permanent in [0, 7 * PAGE + 1, 24 << 20] {
                let bytes = mib << 20;
                let p = Plan::new(bytes, permanent).unwrap();
                assert_eq!(p.frames * PAGE + p.bytes, bytes);
                assert!(p.bytes.is_multiple_of(BLOCK));
                assert_eq!(
                    p.heap_pages,
                    (2 * p.frames.next_power_of_two()).min(virtual_buddy::MAX_PAGES),
                );
                assert_eq!(p.heap_is_capped(), p.heap_pages < 2 * p.frames);
                assert!(p.bytes <= MAX_METADATA_DIRS * ROOT_SPAN);
                assert!(p.heap_pages <= p.leaves * 512);
                assert!(p.leaves <= p.directories * 512);
                assert!(Plan::for_frames(p.frames, permanent).unwrap().bytes <= p.bytes);
                assert!(
                    Plan::for_frames(p.frames + 512, permanent).unwrap().bytes > p.bytes - BLOCK
                );
            }
        }
    }

    #[test]
    fn large_machine_plans_cover_frames_outside_the_heap_va_aperture() {
        let plan = Plan::new(1 << 40, 256 << 20).unwrap();
        assert!(plan.heap_is_capped());
        assert_eq!(plan.heap_pages * PAGE, 256 << 30);
        assert!(plan.frames * PAGE > 1000 << 30);
        assert!(plan.bytes > 16 << 30 && plan.bytes <= 32 << 30);
        assert_eq!(plan.frames * PAGE + plan.bytes, 1 << 40);
    }

    #[test]
    fn refuse_overflow_inadequate_ram_and_partial_pages() {
        for bytes in [
            0,
            42,
            BLOCK,
            32 << 20,
            (1 << 30) + 1,
            (1 << 40) + PAGE,
            usize::MAX,
        ] {
            assert!(Plan::new(bytes, 32 << 20).is_none());
        }
        assert!(Plan::new(1 << 30, usize::MAX).is_none());
    }
}
