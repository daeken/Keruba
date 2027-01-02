//! Byte-to-page admission shared by brk-adjacent replacements and munmap.

macro_rules! heap_source {
    ($data:ident, $step:ident) => {
        $data! {
            pub(super) const PAGE: usize = 4096;
            #[cfg(keruba_xavier)]
            pub(super) const HEAP_END: usize = 0x0a00_0000;
            #[cfg(not(keruba_xavier))]
            pub(super) const HEAP_END: usize = 0x0800_0000;
        }

        $step! {
            pub(super) fn rounded_end(start: usize, len: usize) -> (out: Result<usize, i32>)
            [ensures rounded(start, len, out),]
            {
                if start % PAGE != 0 || len == 0 {
                    return Err(22);
                }
                if len > usize::MAX - start {
                    return Err(12);
                }
                let end = start + len;
                let tail = end % PAGE;
                if tail == 0 {
                    return Ok(end);
                }
                let padding = PAGE - tail;
                if padding > usize::MAX - end {
                    return Err(12);
                }
                Ok(end + padding)
            }
        }

        $step! {
            pub(super) fn inside(floor: usize, top: usize, start: usize, bytes: usize) -> (out: bool)
            [ensures out == covered(floor, top, start, bytes),]
            {
                // Each selected page must start below the byte-granular break.
                // Test the last page's start without rounding the break upwards.
                floor >= 0x10000 && floor % PAGE == 0 && floor <= start && start % PAGE == 0
                    && start < top && top <= HEAP_END
                    && bytes >= PAGE && bytes % PAGE == 0 && bytes <= HEAP_END - start
                    && start + bytes - PAGE < top
            }
        }
    };
}

macro_rules! data {
    ($($item:tt)*) => { $($item)* };
}

macro_rules! step {
    ($vis:vis fn $name:ident ($($args:tt)*) -> ($result:ident : $ret:ty)
        [$($contract:tt)*] $body:block) => {
        #[allow(clippy::manual_is_multiple_of, reason = "Verus checks the same arithmetic")]
        $vis fn $name($($args)*) -> $ret $body
    };
}

heap_source!(data, step);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rounded_end_matches_checked_arithmetic_at_both_overflow_steps() {
        for start in [0, 1, PAGE, HEAP_END, usize::MAX - PAGE + 1, usize::MAX] {
            for len in [
                0,
                1,
                PAGE - 1,
                PAGE,
                PAGE + 1,
                usize::MAX - PAGE,
                usize::MAX,
            ] {
                let expected = if !start.is_multiple_of(PAGE) || len == 0 {
                    Err(22)
                } else {
                    start
                        .checked_add(len)
                        .and_then(|n| n.checked_next_multiple_of(PAGE))
                        .ok_or(12)
                };
                assert_eq!(rounded_end(start, len), expected);
            }
        }
    }

    #[test]
    fn one_byte_on_either_side_of_each_break_changes_the_page_set() {
        let base = HEAP_END - 4 * PAGE;
        for top in base..=HEAP_END + 1 {
            for index in 0..5 {
                let at = base + index * PAGE;
                for bytes in [0, 1, PAGE, PAGE + 1, 2 * PAGE, 4 * PAGE, usize::MAX] {
                    let expected = top <= HEAP_END
                        && bytes != 0
                        && bytes.is_multiple_of(PAGE)
                        && at
                            .checked_add(bytes)
                            .is_some_and(|end| end <= top.next_multiple_of(PAGE));
                    assert_eq!(inside(base, top, at, bytes), expected);
                }
            }
        }
        assert!(!inside(0, HEAP_END, base, PAGE));
        assert!(!inside(base + 1, HEAP_END, base + PAGE, PAGE));
        assert!(!inside(base, HEAP_END, base - PAGE, PAGE));
        assert!(!inside(base, HEAP_END, base + 1, PAGE));
    }
}
