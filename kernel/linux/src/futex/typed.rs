//! Single-word Linux futex calls (454–456) share the original queues.
//! Translate only the 32-bit ABI. A typed wake with a zero limit checks
//! its arguments but must not inherit the older wake-at-least-one rule.
use super::{Kernel, Result, enter_typed, memory};

impl Kernel<'_> {
    pub(crate) fn typed_futex(&mut self, num: usize, a: [usize; 6]) -> Result<usize> {
        enter_typed(self, num, a, memory::USER_LIMIT)
    }
}

#[cfg(test)]
mod tests {
    use crate::futex::arguments::{
        PRIVATE, REALTIME, SIZE_U32, WAIT_BITSET, WAKE_BITSET, scope, single,
    };
    const EINVAL: i32 = 22;
    const WORD: usize = (SIZE_U32 | PRIVATE) as usize;

    #[test]
    fn single_word_widths_and_clocks_follow_the_typed_abi() {
        let mut a = [0x1000, 7, 4, WORD, 0, 2];
        let op = (WAIT_BITSET | PRIVATE) as usize;
        // Without a deadline, Linux ignores the clock selector.
        assert_eq!(single(455, a), Ok([0x1000, op, 7, 0, 0, 4]));
        a[4] = 0x3000;
        assert_eq!(single(455, a), Err(EINVAL));
        a[5] = 1;
        assert_eq!(single(455, a), Ok([0x1000, op, 7, 0x3000, 0, 4]));
        a[5] = 0;
        assert_eq!(
            single(455, a),
            Ok([0x1000, op | REALTIME as usize, 7, 0x3000, 0, 4])
        );
        a[2] = usize::MAX;
        assert_eq!(single(455, a), Err(EINVAL));
        a[2] = 4;
        a[1] = 1 << 32;
        for number in [454, 455] {
            assert_eq!(single(number, a), Err(EINVAL));
        }
        for flags in [0, 1, 3, 4, 0x80, 0x81, 0x83, 0x182] {
            assert_eq!(scope(flags), Err(EINVAL));
        }
        assert_eq!(scope(SIZE_U32), Ok(0));
    }

    #[cfg(not(any(feature = "disk", keruba_network)))]
    #[test]
    fn typed_wake_has_a_strict_limit_and_shares_the_legacy_queue() {
        use crate::{
            RETRY,
            test_support::{USER, kernel},
        };
        let mut arena = [0; 4096];
        let mut k = kernel(&mut arena);
        let mm = k.task().mm;
        k.tasks[1].mm = k.spaces.share(mm);
        k.current = 1;
        assert_eq!(k.typed_futex(455, [USER, 0, 4, WORD, 0, 1]), Err(RETRY));
        let seq = k.futex_seq;
        // A retry cannot parse a new descriptor pair or change its sequence.
        assert_eq!(k.typed_futex(456, [0; 6]), Err(RETRY));
        assert_eq!(k.futex_seq, seq);
        k.current = 0;
        for (mask, count, result) in [(0, 0, Err(EINVAL)), (4, 0, Ok(0)), (2, 1, Ok(0))] {
            assert_eq!(k.typed_futex(454, [USER, mask, count, WORD, 0, 0]), result);
        }
        assert_eq!(
            k.futex([USER, (WAKE_BITSET | PRIVATE) as usize, 1, 0, 0, 4]),
            Ok(1)
        );
        k.current = 1;
        assert_eq!(k.typed_futex(455, [0; 6]), Ok(0));
        assert!(k.task().pending.futex.is_none());
    }

    #[cfg(not(any(feature = "disk", keruba_network)))]
    #[test]
    fn requeue_reports_the_first_descriptor_error_before_reading_the_second() {
        use crate::test_support::{USER, kernel};
        use keruba_linux::layout::PAGE;
        let mut arena = [0; 4096];
        let mut k = kernel(&mut arena);
        // The fixture maps exactly one page. Only the source record fits.
        let first = USER + PAGE - 24;
        let args = [first, 0, 0, 1, 0, 0];
        k.copyout(first + 8, &USER.to_le_bytes()).unwrap();
        k.copyout(first + 16, &WORD.to_le_bytes()).unwrap();
        assert_eq!(k.typed_futex(456, args), Err(14));
        // A nonzero reserved field fails during source validation.
        k.copyout(first + 20, &1u32.to_le_bytes()).unwrap();
        assert_eq!(k.typed_futex(456, args), Err(EINVAL));
        assert_eq!(k.futex_seq, 0);
        assert!(k.task().pending.futex.is_none());
    }

    #[cfg(not(any(feature = "disk", keruba_network)))]
    #[test]
    fn requeue_checks_both_descriptors_and_compares_only_the_source() {
        use crate::test_support::{USER, kernel};
        let mut arena = [0; 4096];
        let mut k = kernel(&mut arena);
        let args = [USER, 0, 0, 1, 0, 0];
        let (from, to) = (USER + 64, USER + 68);
        for (offset, value) in [(8, from), (16, WORD), (24, 9), (32, to), (40, WORD)] {
            k.copyout(USER + offset, &value.to_le_bytes()).unwrap();
        }
        assert_eq!(k.typed_futex(456, args), Ok(0));
        k.copyout(USER, &7u64.to_le_bytes()).unwrap();
        assert_eq!(k.typed_futex(456, args), Err(11));
        for (offset, value) in [(24, 1u64 << 32), (40, 2), (40, WORD as u64 | 1 << 32)] {
            k.copyout(USER + offset, &value.to_le_bytes()).unwrap();
            assert_eq!(k.typed_futex(456, args), Err(EINVAL));
            k.copyout(USER + 24, &0u64.to_le_bytes()).unwrap();
        }
        assert_eq!(k.futex_seq, 0);
    }
}
