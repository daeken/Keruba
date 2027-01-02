//! Runtime anonymous reservations allocate one bitmap page for each
//! populated 128 MiB virtual chunk. The directory owns every bitmap.
extern crate alloc;

use self::alloc::vec::Vec;
use super::{PAGE, START, bitmap, bitmap_address};
use crate::memory::{NO_MEMORY, Result};
use core::ops::Range;

const WORDS: usize = PAGE / size_of::<u64>();
const CHUNK_BYTES: usize = WORDS * 64 * PAGE;
type Bits = [u64; WORDS];

struct Chunk {
    number: usize,
    bits: Vec<u64>,
    occupied: usize,
}

impl Chunk {
    fn empty(number: usize) -> Result<Self> {
        #[cfg(test)]
        if !tests::allow_allocation() {
            return Err(NO_MEMORY);
        }
        let mut bits = Vec::new();
        bits.try_reserve_exact(WORDS).map_err(|_| NO_MEMORY)?;
        bits.resize(WORDS, 0);
        Ok(Self {
            number,
            bits,
            occupied: 0,
        })
    }

    fn bits(&self) -> &Bits {
        self.bits.as_slice().try_into().expect("bitmap page size")
    }

    fn bits_mut(&mut self) -> &mut Bits {
        self.bits
            .as_mut_slice()
            .try_into()
            .expect("bitmap page size")
    }

    fn contains(&self, offset: usize) -> bool {
        bitmap::contains::<WORDS, 0, CHUNK_BYTES>(self.bits(), offset)
    }

    fn insert_range(&mut self, range: Range<usize>) -> usize {
        let mut added = 0;
        for offset in range.step_by(PAGE) {
            if !self.contains(offset) {
                bitmap::insert::<WORDS, 0, CHUNK_BYTES>(self.bits_mut(), offset);
                added += 1;
            }
        }
        self.occupied += added;
        added
    }

    fn remove(&mut self, offset: usize) -> bool {
        let present = bitmap::remove::<WORDS, 0, CHUNK_BYTES>(self.bits_mut(), offset);
        self.occupied -= usize::from(present);
        present
    }
}

pub(in crate::memory) struct RuntimeReservations {
    chunks: Vec<Chunk>,
}

impl RuntimeReservations {
    pub(in crate::memory) const EMPTY: Self = Self { chunks: Vec::new() };

    pub(in crate::memory) fn empty(&self) -> bool {
        self.chunks.is_empty()
    }

    fn offsets(range: Range<usize>) -> Range<usize> {
        let start = bitmap_address(range.start).expect("validated reservation start");
        let last = bitmap_address(range.end - 1).expect("validated reservation end");
        assert_eq!(range.len() - 1, last - start);
        start - START..last - START + 1
    }

    fn locate(&self, offset: usize) -> Option<usize> {
        self.chunks
            .binary_search_by_key(&(offset / CHUNK_BYTES), |chunk| chunk.number)
            .ok()
    }

    pub(in crate::memory) fn contains(&self, va: usize) -> bool {
        bitmap_address(va).is_some_and(|address| {
            let offset = address - START;
            self.locate(offset)
                .is_some_and(|slot| self.chunks[slot].contains(offset % CHUNK_BYTES))
        })
    }

    /// Occupancy starting at a page-aligned VA, up to the exclusive limit.
    /// A completely reserved chunk, an absent chunk or a uniform word needs
    /// only one lookup. Callers can merge adjacent pieces with the same state.
    #[cfg(all(feature = "xavier-root", any(keruba_runtime, test)))]
    pub(in crate::memory) fn span(&self, va: usize, end: usize) -> (bool, usize) {
        debug_assert!(va < end && va.is_multiple_of(PAGE) && end.is_multiple_of(PAGE));
        let Some(addr) = bitmap_address(va) else {
            return (false, if va < START { end.min(START) } else { end });
        };
        let offset = addr - START;
        let within = offset % CHUNK_BYTES;
        let chunk_end = end.min(va + CHUNK_BYTES - within);
        let Some(slot) = self.locate(offset) else {
            return (false, chunk_end);
        };
        let chunk = &self.chunks[slot];
        if chunk.occupied == CHUNK_BYTES / PAGE {
            return (true, chunk_end);
        }
        let page = within / PAGE;
        let bit = page % 64;
        let word = chunk.bits[page / 64] >> bit;
        let present = word & 1 != 0;
        let changed = if present { !word } else { word };
        let pages = (changed.trailing_zeros() as usize).min(64 - bit);
        (present, end.min(va + pages * PAGE))
    }

    pub(in crate::memory) fn remove(&mut self, va: usize) -> bool {
        let Some(address) = bitmap_address(va) else {
            return false;
        };
        let offset = address - START;
        let Some(slot) = self.locate(offset) else {
            return false;
        };
        if !self.chunks[slot].remove(offset % CHUNK_BYTES) {
            return false;
        }
        if self.chunks[slot].occupied == 0 {
            self.chunks.remove(slot);
            if self.chunks.is_empty() {
                self.clear();
            }
        }
        true
    }

    /// Allocate every missing chunk before mutating any reservation.
    /// The caller must commit insert_range without a fallible step in between.
    pub(in crate::memory) fn prepare(&mut self, range: Range<usize>) -> Result<()> {
        let offsets = Self::offsets(range);
        let numbers = offsets.start / CHUNK_BYTES..offsets.end.div_ceil(CHUNK_BYTES);
        let missing = |number: &usize| self.locate(number * CHUNK_BYTES).is_none();
        let count = numbers.clone().filter(missing).count();
        if count == 0 {
            return Ok(());
        }
        let mut prepared = Vec::new();
        prepared.try_reserve_exact(count).map_err(|_| NO_MEMORY)?;
        for number in numbers.filter(missing) {
            prepared.push(Chunk::empty(number)?);
        }
        self.chunks
            .try_reserve_exact(count)
            .map_err(|_| NO_MEMORY)?;
        self.chunks.append(&mut prepared);
        self.chunks.sort_unstable_by_key(|chunk| chunk.number);
        Ok(())
    }

    pub(in crate::memory) fn insert_range(&mut self, range: Range<usize>) -> usize {
        let offsets = Self::offsets(range);
        let first = self.locate(offsets.start).expect("prepared range start");
        let last = self.locate(offsets.end - 1).expect("prepared range end");
        let mut added = 0;
        for chunk in &mut self.chunks[first..=last] {
            let start = chunk.number * CHUNK_BYTES;
            let local = offsets.start.saturating_sub(start)..(offsets.end - start).min(CHUNK_BYTES);
            added += chunk.insert_range(local);
        }
        added
    }

    pub(in crate::memory) fn try_duplicate(&self) -> Result<Self> {
        let mut copy = Self::EMPTY;
        copy.chunks
            .try_reserve_exact(self.chunks.len())
            .map_err(|_| NO_MEMORY)?;
        for original in &self.chunks {
            let mut chunk = Chunk::empty(original.number)?;
            chunk.bits_mut().copy_from_slice(original.bits());
            chunk.occupied = original.occupied;
            copy.chunks.push(chunk);
        }
        Ok(copy)
    }

    pub(in crate::memory) fn clear(&mut self) {
        self.chunks = Vec::new();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::cell::Cell;
    use std::thread_local;

    thread_local! {
        static ALLOCS: Cell<Option<usize>> = const { Cell::new(None) };
    }

    pub(super) fn allow_allocation() -> bool {
        ALLOCS.with(|budget| match budget.get() {
            None => true,
            Some(0) => {
                budget.set(None);
                false
            }
            Some(count) => {
                budget.set(Some(count - 1));
                true
            }
        })
    }

    #[cfg(feature = "xavier-root")]
    #[test]
    fn proc_maps_span_preserves_holes_and_skips_full_chunks() {
        let mut guards = RuntimeReservations::EMPTY;
        let end = START + 2 * CHUNK_BYTES;
        let range = START + CHUNK_BYTES..end;
        guards.prepare(range.clone()).unwrap();
        guards.insert_range(range.clone());
        assert_eq!(guards.span(START, end), (false, range.start));
        assert_eq!(guards.span(range.start, end), (true, end));
        let hole = range.start + 62 * PAGE;
        assert!(guards.remove(hole));
        assert_eq!(guards.span(range.start, end), (true, hole));
        assert_eq!(guards.span(hole, end), (false, hole + PAGE));
        assert_eq!(guards.span(hole + PAGE, end), (true, hole + 2 * PAGE));
    }

    #[test]
    fn sparse_chunks_cross_boundaries_and_release_the_last_bitmap() {
        let mut reservations = RuntimeReservations::EMPTY;
        let edge = START + CHUNK_BYTES;
        let range = edge - PAGE..edge + PAGE;
        reservations.prepare(range.clone()).unwrap();
        assert_eq!(reservations.insert_range(range.clone()), 2);
        assert_eq!(reservations.insert_range(range.clone()), 0);
        assert_eq!(reservations.chunks.len(), 2);
        assert!(reservations.contains(edge - 1));
        assert!(reservations.contains(edge + PAGE - 1));
        assert!(!reservations.contains(edge + PAGE));
        assert!(reservations.remove(edge - 1));
        assert!(!reservations.remove(edge - 1));
        assert_eq!(reservations.chunks.len(), 1);
        assert!(reservations.remove(edge + PAGE - 1));
        assert!(reservations.empty());
        assert_eq!(reservations.chunks.capacity(), 0);
    }

    #[test]
    fn failed_prepare_and_failed_fork_preserve_the_existing_bitmap() {
        let mut reservations = RuntimeReservations::EMPTY;
        let original = START..START + PAGE;
        reservations.prepare(original.clone()).unwrap();
        reservations.insert_range(original);
        let edge = START + CHUNK_BYTES;
        let addition = edge..edge + CHUNK_BYTES + PAGE;
        ALLOCS.with(|budget| budget.set(Some(1)));
        assert!(matches!(
            reservations.prepare(addition.clone()),
            Err(NO_MEMORY)
        ));
        assert_eq!(reservations.chunks.len(), 1);
        assert!(reservations.contains(START));
        assert!(!reservations.contains(edge));

        reservations.prepare(addition.clone()).unwrap();
        reservations.insert_range(addition);
        ALLOCS.with(|budget| budget.set(Some(1)));
        assert!(matches!(reservations.try_duplicate(), Err(NO_MEMORY)));
        assert!(reservations.contains(START));
        assert!(reservations.contains(edge));
        let mut child = reservations.try_duplicate().unwrap();
        assert!(child.remove(edge));
        assert!(!child.contains(edge));
        assert!(reservations.contains(edge));
        child.clear();
        assert!(child.empty());
    }

    #[test]
    fn sparse_offsets_cover_the_last_arena_page() {
        use crate::vm::END;
        let mut reservations = RuntimeReservations::EMPTY;
        let last_page = END - PAGE..END;
        reservations.prepare(last_page.clone()).unwrap();
        assert_eq!(reservations.insert_range(last_page), 1);
        assert!(reservations.contains(END - 1));
        assert!(!reservations.contains(END));
        assert!(!reservations.remove(START - 1));
        assert!(reservations.remove(END - PAGE));
        assert!(reservations.empty());
    }
}
