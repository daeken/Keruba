//! First-fit placement for non-fixed mmap. A cursor remembers a prefix
//! observed to be fully mapped. It never certifies that a page is free.
use super::{MAP32_START, PAGE, START};
use core::ops::Range;

mod step;
const _: () = assert!(PAGE == step::PAGE);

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
            self.normal = step::reopen(self.normal, start);
        } else if start >= MAP32_START {
            self.low = step::reopen(self.low, start);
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
    let last = step::last_start(end, bytes)?;
    while let Some(end) = step::probe_end(candidate, last, bytes) {
        let conflict = (candidate..end).step_by(PAGE).find(|&va| mapped(va));
        let Some(va) = conflict else {
            return Some(candidate);
        };
        candidate = step::advance(prefix, va);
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
    fn skips_to_the_aligned_limit_without_hiding_a_shorter_hole() {
        let end = usize::MAX & !(PAGE - 1);
        let hole = end - 2 * PAGE;
        let hit = end - PAGE;
        let mut prefix = hole;
        let mut probed = [0; 2];
        let mut count = 0;
        assert_eq!(
            first_fit(&mut prefix, end, 2 * PAGE, |va| {
                probed[count] = va;
                count += 1;
                va == hit
            }),
            None
        );
        assert_eq!(probed, [hole, hit]);
        assert_eq!(prefix, hole);
        assert_eq!(
            first_fit(&mut prefix, end, PAGE, |va| va == hit),
            Some(hole)
        );

        prefix = hit;
        assert_eq!(first_fit(&mut prefix, end, PAGE, |_| true), None);
        assert_eq!(prefix, end);
        assert_eq!(first_fit(&mut prefix, PAGE, 2 * PAGE, |_| panic!()), None);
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
