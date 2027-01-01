//! Untouched anonymous PROT_NONE pages have no leaf and no frame.
//! The fixed bitmap covers the mmap arena exactly. Any split, removal or
//! partial replacement is infallible after argument validation. The map
//! lives in the CPU 0 reservation bank, never in a worker packet.
#[cfg(not(keruba_runtime))]
use super::REGIONS;
use super::{PAGE, ReservedPages};
use crate::vm::{END, START};

#[path = "sparse/bitmap.rs"]
mod bitmap;

const WORDS: usize = (END - START) / (64 * PAGE);
const _: () = assert!(
    PAGE == bitmap::PAGE_BYTES
        && START.is_multiple_of(PAGE)
        && START < END
        && (END - START).is_multiple_of(64 * PAGE)
);

#[cfg_attr(not(keruba_runtime), derive(Clone, Copy))]
pub(super) struct Reservations {
    #[cfg(not(keruba_runtime))]
    pub files: [ReservedPages; REGIONS],
    #[cfg(keruba_runtime)]
    pub files: super::platform::dynamic::RegionPages<ReservedPages>,
    anonymous: [u64; WORDS],
}

impl Reservations {
    #[cfg(not(keruba_runtime))]
    pub const EMPTY: Self = Self {
        files: [ReservedPages::EMPTY; REGIONS],
        anonymous: [0; WORDS],
    };

    pub fn empty(&self) -> bool {
        #[cfg(keruba_runtime)]
        let empty = self.files.empty();
        #[cfg(not(keruba_runtime))]
        let empty = self.files.iter().all(ReservedPages::empty);
        empty && self.anonymous.iter().all(|&word| word == 0)
    }

    pub fn contains(&self, va: usize) -> bool {
        bitmap::contains::<WORDS, START, END>(&self.anonymous, va)
    }

    pub fn insert(&mut self, va: usize) {
        bitmap::insert::<WORDS, START, END>(&mut self.anonymous, va);
    }

    pub fn remove(&mut self, va: usize) -> bool {
        bitmap::remove::<WORDS, START, END>(&mut self.anonymous, va)
    }

    pub fn inherit(&mut self, source: &Self) {
        self.anonymous.copy_from_slice(&source.anonymous);
    }

    pub fn clear_anonymous(&mut self) {
        self.anonymous.fill(0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn address_selection_covers_every_bitmap_word_and_both_arena_edges() {
        let mut reservations = Reservations::EMPTY;
        let pages = (END - START) / PAGE;
        let selected = [0, 1, 63, 64, 65, pages - 2, pages - 1];
        for index in selected {
            reservations.insert(START + index * PAGE + PAGE / 2);
        }
        for index in 0..pages {
            let base = START + index * PAGE;
            let occupied = selected.contains(&index);
            assert_eq!(reservations.contains(base), occupied);
            assert_eq!(reservations.contains(base + PAGE - 1), occupied);
        }
    }

    #[test]
    fn removal_reports_previous_occupancy_and_preserves_every_other_page() {
        let mut reservations = Reservations::EMPTY;
        let mut occupied = [true; 2 * 64 + 1];
        for index in 0..occupied.len() {
            reservations.insert(START + index * PAGE);
        }
        for index in [0, 63, 64, 127, 128] {
            let address = START + index * PAGE;
            assert!(reservations.remove(address + PAGE - 1));
            assert!(!reservations.remove(address));
            occupied[index] = false;
            for (other, state) in occupied.iter().enumerate() {
                assert_eq!(reservations.contains(START + other * PAGE), *state);
            }
        }
    }

    #[test]
    fn addresses_outside_the_arena_leave_the_bitmap_unchanged() {
        let mut reservations = Reservations::EMPTY;
        reservations.insert(START);
        reservations.insert(END - 1);
        let original = reservations.anonymous;
        for address in [0, START - 1, END, usize::MAX] {
            assert!(!reservations.contains(address));
            assert!(!reservations.remove(address));
            assert_eq!(reservations.anonymous, original);
        }
    }

    #[test]
    #[should_panic(expected = "value & mask == 0")]
    fn inserting_the_same_page_twice_is_rejected() {
        let mut reservations = Reservations::EMPTY;
        reservations.insert(START + PAGE - 1);
        reservations.insert(START);
    }
}
