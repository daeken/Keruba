//! Untouched anonymous PROT_NONE pages have no leaf and no frame.
//! The fixed bitmap covers the mmap arena exactly. Any split, removal or
//! partial replacement is infallible after argument validation. The map
//! lives in the CPU 0 reservation bank, never in a worker packet.
use super::{PAGE, REGIONS, ReservedPages};
use crate::vm::{END, START};

const WORDS: usize = (END - START) / (64 * PAGE);
const _: () = assert!(START < END && (END - START).is_multiple_of(64 * PAGE));

#[derive(Clone, Copy)]
pub(super) struct Reservations {
    pub files: [ReservedPages; REGIONS],
    anonymous: [u64; WORDS],
}

impl Reservations {
    pub const EMPTY: Self = Self {
        files: [ReservedPages::EMPTY; REGIONS],
        anonymous: [0; WORDS],
    };

    pub fn empty(&self) -> bool {
        self.files.iter().all(ReservedPages::empty) && self.anonymous.iter().all(|&word| word == 0)
    }

    fn bit(va: usize) -> (usize, u64) {
        let index = (va - START) / PAGE;
        (index / 64, 1 << (index % 64))
    }

    pub fn contains(&self, va: usize) -> bool {
        if !(START..END).contains(&va) {
            return false;
        }
        let (word, mask) = Self::bit(va);
        self.anonymous[word] & mask != 0
    }

    pub fn insert(&mut self, va: usize) {
        let (word, mask) = Self::bit(va);
        assert_eq!(self.anonymous[word] & mask, 0);
        self.anonymous[word] |= mask;
    }

    pub fn remove(&mut self, va: usize) -> bool {
        if !(START..END).contains(&va) {
            return false;
        }
        let (word, mask) = Self::bit(va);
        let occupied = self.anonymous[word] & mask != 0;
        self.anonymous[word] &= !mask;
        occupied
    }

    pub fn inherit(&mut self, source: &Self) {
        self.anonymous.copy_from_slice(&source.anonymous);
    }

    pub fn clear_anonymous(&mut self) {
        self.anonymous.fill(0);
    }
}
