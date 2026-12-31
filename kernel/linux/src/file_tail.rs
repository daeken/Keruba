//! Software reservations for whole pages beyond the end of a mapped file
//! and for untouched anonymous PROT_NONE ranges.
//! Each word records presence and two permission bits for 64 virtual pages.
use super::retirement::Perm;

macro_rules! file_tail_source {
    ($data:ident, $step:ident, $facts:ident) => {
        $data! {
            pub(super) const PAGE_BYTES: usize = 4096;
            pub(super) const REGION_BYTES: usize = 2 * 1024 * 1024;
            const PAGES: usize = REGION_BYTES / PAGE_BYTES;
            const WORDS: usize = PAGES / 64;

            #[derive(Clone, Copy, Debug, PartialEq, Eq)]
            pub(crate) enum FileFault {
                BeyondEof,
                Permission,
            }

            #[derive(Clone, Copy)]
            struct ReservationWord {
                present: u64,
                low: u64,
                high: u64,
            }
        }

        $step! {
            fn location(va: usize) -> (out: (usize, u32))
            [
                ensures
                    WORDS == 8,
                    out.0 < WORDS,
                    out.1 < 64,
                    out.0 as int * 64 + out.1 as int == va as int / 4096 % 512,
            ]
            {
                let page = va / PAGE_BYTES % PAGES;
                (page / 64, (page % 64) as u32)
            }
        }

        $step! {
            fn get_word(word: ReservationWord, bit: u32) -> (out: Option<Perm>)
            [
                requires bit < 64,
                ensures out == permission(word, bit),
            ]
            {
                let mask = 1u64 << bit;
                $facts! {
                    selected_bit(word.present, bit);
                    selected_bit(word.low, bit);
                    selected_bit(word.high, bit);
                }
                if word.present & mask == 0 {
                    return None;
                }
                Some(match (word.low & mask != 0, word.high & mask != 0) {
                    (false, false) => Perm::None,
                    (true, false) => Perm::Read,
                    (false, true) => Perm::Write,
                    (true, true) => Perm::Execute,
                })
            }
        }

        $step! {
            fn set_word(before: ReservationWord, bit: u32, perm: Perm) -> (out: ReservationWord)
            [
                requires bit < 64,
                ensures
                    selected(out, bit) == (true, flags(perm).0, flags(perm).1),
                    unchanged_elsewhere(before, out, bit),
                    permission(out, bit) == Some(perm),
            ]
            {
                let mask = 1u64 << bit;
                let low = if matches!(perm, Perm::Read | Perm::Execute) { mask } else { 0 };
                let high = if matches!(perm, Perm::Write | Perm::Execute) { mask } else { 0 };
                let after = ReservationWord {
                    present: before.present | mask,
                    low: (before.low & !mask) | low,
                    high: (before.high & !mask) | high,
                };
                $facts! { set_properties(before, after, bit, perm, low, high); }
                after
            }
        }

        $step! {
            fn clear_word(before: ReservationWord, bit: u32) -> (out: (ReservationWord, bool))
            [
                requires bit < 64,
                ensures
                    out.1 == bit_at(before.present, bit),
                    selected(out.0, bit) == (false, false, false),
                    unchanged_elsewhere(before, out.0, bit),
                    permission(out.0, bit).is_none(),
            ]
            {
                let mask = 1u64 << bit;
                let after = ReservationWord {
                    present: before.present & !mask,
                    low: before.low & !mask,
                    high: before.high & !mask,
                };
                $facts! {
                    clear_properties(before, after, bit);
                    selected_bit(before.present, bit);
                }
                (after, before.present & mask != 0)
            }
        }

        $step! {
            pub(super) fn classify(perm: Option<Perm>, write: bool, execute: bool) -> (out: Option<FileFault>)
            [
                ensures out == fault(perm, write, execute),
            ]
            {
                let perm = perm?;
                let allowed = match perm {
                    Perm::Read => !write && !execute,
                    Perm::Write => !execute,
                    Perm::Execute => !write,
                    Perm::None => false,
                };
                Some(if allowed {
                    FileFault::BeyondEof
                } else {
                    FileFault::Permission
                })
            }
        }
    };
}

macro_rules! data {
    ($($item:tt)*) => { $($item)* };
}
macro_rules! step {
    ($vis:vis fn $name:ident ($($args:tt)*) -> ($result:ident : $ret:ty)
        [$($contracts:tt)*] $body:block) => {
        $vis fn $name($($args)*) -> $ret $body
    };
}
macro_rules! no_facts {
    ($($body:tt)*) => {};
}
file_tail_source!(data, step, no_facts);

/// Each instance belongs to one region in one live address space.
#[derive(Clone, Copy)]
pub(super) struct ReservedPages {
    words: [ReservationWord; WORDS],
    // Keep the original mapping class independently of the current access bits.
    text: [u64; WORDS],
    // A no-access anonymous reservation produces a fresh zero page if
    // access is granted. A file hole beyond EOF must keep raising SIGBUS.
    zero: [u64; WORDS],
}

impl ReservedPages {
    pub(super) const EMPTY: Self = Self {
        words: [ReservationWord {
            present: 0,
            low: 0,
            high: 0,
        }; WORDS],
        text: [0; WORDS],
        zero: [0; WORDS],
    };

    pub(super) fn get(&self, va: usize) -> Option<Perm> {
        let (word, bit) = location(va);
        get_word(self.words[word], bit)
    }

    pub(super) fn text(&self, va: usize) -> bool {
        let (word, bit) = location(va);
        self.text[word] & (1 << bit) != 0
    }

    pub(super) fn reserve(&mut self, va: usize, perm: Perm, text: bool) {
        assert!(self.get(va).is_none());
        let (word, bit) = location(va);
        if text {
            self.text[word] |= 1 << bit;
        }
        self.set(va, perm);
    }

    pub(super) fn defer_zero(&mut self, va: usize) {
        assert!(self.get(va) == Some(Perm::None) && !self.text(va));
        let (word, bit) = location(va);
        self.zero[word] |= 1 << bit;
    }

    pub(super) fn zero(&self, va: usize) -> bool {
        let (word, bit) = location(va);
        self.zero[word] & (1 << bit) != 0
    }

    pub(super) fn set(&mut self, va: usize, perm: Perm) {
        let (word, bit) = location(va);
        self.words[word] = set_word(self.words[word], bit, perm);
    }

    pub(super) fn clear(&mut self, va: usize) -> bool {
        let (word, bit) = location(va);
        let (after, present) = clear_word(self.words[word], bit);
        self.words[word] = after;
        self.text[word] &= !(1 << bit);
        self.zero[word] &= !(1 << bit);
        present
    }

    pub(super) fn empty(&self) -> bool {
        self.words.iter().all(|word| word.present == 0)
            && self.text == [0; WORDS]
            && self.zero == [0; WORDS]
    }
}
