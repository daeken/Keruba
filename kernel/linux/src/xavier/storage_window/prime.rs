//! Page geometry for the CPU0 read-only KMS aperture. Physical DMA
//! addresses are valid here only for our direct-mapped GV11B platform.
use super::{PAGE, PAGES, SLOT};

pub const BATCH: usize = 128;
pub const FIRST: usize = 512 - BATCH;
const _: () = assert!(SLOT + PAGES.len() <= FIRST && PAGE == 4096);

// The Tegra Nouveau platform uses 38 address bits, independent of GPU VA.
const DMA_END: u64 = 1 << 38;

pub const fn valid_dma(address: u64) -> bool {
    address != 0 && address < DMA_END && address.is_multiple_of(PAGE as u64)
}

/// Validate the entire requested prefix before the first page is published.
/// An aligned address alone confers no ownership. The MMU accepts these
/// addresses only through the retained buffer object.
pub fn batches(pages: &[u64], count: usize) -> Option<core::slice::Chunks<'_, u64>> {
    let prefix = pages.get(..count)?;
    prefix
        .iter()
        .copied()
        .all(valid_dma)
        .then(|| prefix.chunks(BATCH))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exact_prefix_including_short_final_batches() {
        let pages: [u64; 2026] = core::array::from_fn(|i| {
            // Reverse order with gaps, repeated pages and >32-bit PAs.
            DMA_END - ((i % 257 + 1) * 3 * PAGE) as u64
        });
        for count in [0, 1, BATCH - 1, BATCH, BATCH + 1, 2 * BATCH, 2025] {
            let mut copied = 0;
            let groups = batches(&pages, count).unwrap();
            assert_eq!(groups.len(), count.div_ceil(BATCH));
            for chunk in groups {
                assert_eq!(chunk.len(), (count - copied).min(BATCH));
                assert!(FIRST + chunk.len() <= 512);
                assert_eq!(chunk, &pages[copied..copied + chunk.len()]);
                copied += chunk.len();
            }
            assert_eq!(copied, count);
        }
        assert!(batches(&pages, usize::MAX).is_none());
    }

    #[test]
    fn refuse_a_bad_tail_before_exposing_the_first_batch() {
        let mut pages = [DMA_END - PAGE as u64; BATCH + 1];
        for bad in [0, 1, PAGE as u64 + 1, DMA_END, u64::MAX] {
            pages[BATCH] = bad;
            assert!(batches(&pages, BATCH).is_some());
            assert!(batches(&pages, BATCH + 1).is_none());
        }
    }
}
