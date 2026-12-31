//! Admission for one planned mapping before any page or leaf is changed.
//! The pool is global. Writeback is drained one inode at a time.
macro_rules! shared_budget_source {
    ($step:ident) => {
        $step! {
            pub(super) fn admits(
                capacity: usize, used: usize, missing: usize,
                limit: usize, writers_outside: usize, count: usize, writable: bool,
            ) -> (ok: bool)
            [ensures ok == fits(capacity, used, missing, limit, writers_outside, count, writable),]
            {
                used <= capacity && missing <= capacity - used
                    && (!writable || (writers_outside <= limit && count <= limit - writers_outside))
            }
        }
    };
}

macro_rules! plain_budget {
    ($vis:vis fn $name:ident ($($args:tt)*) -> ($result:ident : $ret:ty)
        [$($contract:tt)*] $body:block) => {
        #[inline]
        $vis fn $name($($args)*) -> $ret $body
    };
}

shared_budget_source!(plain_budget);

#[cfg(test)]
mod tests {
    use super::admits;

    #[test]
    fn full_pool_can_reuse_pages_and_readers_do_not_charge_writeback() {
        assert!(admits(6, 6, 0, 4, 2, 2, true));
        assert!(!admits(6, 6, 1, 4, 2, 2, true));
        assert!(!admits(6, 6, 0, 4, 3, 2, true));
        assert!(admits(6, 6, 0, 4, 3, 2, false));
        assert!(admits(6, 0, 6, 4, 0, 6, false));
        assert!(!admits(6, 0, 6, 4, 0, 6, true));
    }

    #[test]
    fn both_limits_are_exact_even_for_extreme_counts() {
        let max = usize::MAX;
        assert!(admits(max, max - 1, 1, max, max - 1, 1, true));
        assert!(!admits(max, max, 1, max, 0, 1, false));
        assert!(!admits(max, 0, 1, max, 1, max, true));
        assert!(!admits(0, max, 0, 0, 0, 0, false));
        assert!(!admits(max, 0, 0, 0, max, 0, true));
    }
}
