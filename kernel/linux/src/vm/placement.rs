//! First-fit placement for non-fixed mmap. A cursor remembers a prefix
//! observed to be fully mapped. It never certifies that a page is free.
use super::{MAP32_START, PAGE, START};
use core::ops::Range;

#[derive(Clone, Copy)]
pub(super) struct Search {
    normal: usize,
    low: usize,
}

impl Search {
    pub(super) const EMPTY: Self = Self {
        normal: START,
        low: MAP32_START,
    };

    pub(super) fn reopen(&mut self, start: usize) {
        if start >= START {
            self.normal = self.normal.min(start);
        } else if start >= MAP32_START {
            self.low = self.low.min(start);
        }
    }

    pub(super) fn find(
        &mut self,
        arena: Range<usize>,
        bytes: usize,
        mapped: impl FnMut(usize) -> bool,
    ) -> Option<usize> {
        let prefix = if arena.start == START {
            &mut self.normal
        } else {
            &mut self.low
        };
        first_fit(prefix, arena.end, bytes, mapped)
    }
}

// All endpoints and the nonzero length are page-aligned. Only advance
// the remembered prefix when the very next page is occupied. In
// particular, a hole too short for this allocation stays visible to
// smaller requests. The result is still checked one page at a time.
fn first_fit(
    prefix: &mut usize,
    end: usize,
    bytes: usize,
    mut mapped: impl FnMut(usize) -> bool,
) -> Option<usize> {
    let mut candidate = *prefix;
    let last = end.checked_sub(bytes)?;
    while candidate <= last {
        let conflict = (candidate..candidate + bytes)
            .step_by(PAGE)
            .find(|&va| mapped(va));
        let Some(va) = conflict else {
            return Some(candidate);
        };
        candidate = va + PAGE;
        if va == *prefix {
            *prefix = candidate;
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_small_layouts_match_uncached_first_fit_without_skipping_small_holes() {
        const N: usize = 9;
        for mask in 0..1_usize << N {
            let used = |i| mask & (1_usize << i) != 0;
            let first_hole = (0..N).find(|i| !used(*i)).unwrap_or(N);
            for prefix in 0..=first_hole {
                for len in 1..=N {
                    let want = (0..=N - len).find(|&start| !(start..start + len).any(used));
                    let mut next = START + prefix * PAGE;
                    let actual = first_fit(&mut next, START + N * PAGE, len * PAGE, |va| {
                        used((va - START) / PAGE)
                    });
                    assert_eq!(actual, want.map(|i| START + i * PAGE));
                    assert!((START + prefix * PAGE..=START + first_hole * PAGE).contains(&next));
                }
            }
        }
    }

    #[test]
    fn dense_prefix_is_scanned_once_and_lower_holes_reopen() {
        const PAGES: usize = 16384;
        let mut probes = 0;
        let mut search = Search::EMPTY;
        let arena = START..START + (PAGES + 256) * PAGE;
        for count in PAGES..PAGES + 256 {
            let free = START + count * PAGE;
            assert_eq!(
                search.find(arena.clone(), PAGE, |va| {
                    probes += 1;
                    va < free
                }),
                Some(free)
            );
        }
        assert_eq!(probes, PAGES + 255 + 256);
        let hole = START + 3 * PAGE;
        search.reopen(hole);
        assert_eq!(search.find(arena, PAGE, |va| va != hole), Some(hole));
    }

    #[test]
    fn low_and_normal_searches_do_not_displace_each_other() {
        if START == MAP32_START {
            return;
        }
        let mut search = Search::EMPTY;
        for base in [START, MAP32_START] {
            let end = base + 8 * PAGE;
            assert_eq!(search.find(base..end, PAGE, |_| true), None);
        }
        search.reopen(MAP32_START);
        assert_eq!(search.normal, START + 8 * PAGE);
        assert_eq!(search.low, MAP32_START);
        search.reopen(START);
        assert_eq!(search.normal, START);
    }
}
