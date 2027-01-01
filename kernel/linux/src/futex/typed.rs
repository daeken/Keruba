//! Single-word Linux futex calls (454–456) share the original queues.
//! Translate only the 32-bit ABI. A typed wake with a zero limit checks
//! its arguments but must not inherit the older wake-at-least-one rule.
use super::arguments::{CMP_REQUEUE, PRIVATE, REALTIME, WAIT_BITSET, WAKE_BITSET};
use super::{Kernel, Result, memory, prepare};

const SIZE_U32: u32 = 2;
const EINVAL: i32 = 22;

fn scope(flags: u32) -> Result<u32> {
    if flags & !PRIVATE != SIZE_U32 {
        return Err(EINVAL);
    }
    Ok(flags & PRIVATE)
}

fn single(num: usize, a: [usize; 6]) -> Result<[usize; 6]> {
    let private = scope(a[3] as u32)?;
    // The second argument is a mask for wake and the expected value
    // for wait. Both are unsigned long, but must fit the selected word.
    if a[1] > u32::MAX as usize {
        return Err(EINVAL);
    }
    if num == 454 {
        let [address, mask, count, _, _, _] = a;
        return Ok([address, (WAKE_BITSET | private) as usize, count, 0, 0, mask]);
    }
    let [address, value, mask, _, timeout, clock] = a;
    if mask > u32::MAX as usize {
        return Err(EINVAL);
    }
    let clock_flag = if timeout == 0 {
        0
    } else {
        match clock as i32 {
            0 => REALTIME,
            1 => 0,
            _ => return Err(EINVAL),
        }
    };
    Ok([
        address,
        (WAIT_BITSET | private | clock_flag) as usize,
        value,
        timeout,
        0,
        mask,
    ])
}

// The supported native ABIs both use 24-byte little-endian futex_waitv
// descriptors. Requeue compares the first value. Both must fit the word.
struct Word {
    address: usize,
    value: u32,
    private: u32,
}

impl Word {
    fn read(k: &Kernel<'_>, pointer: usize) -> Result<Self> {
        let mut bytes = [0; 24];
        k.copyin(pointer, &mut bytes)?;
        let value = u64::from_le_bytes(bytes[..8].try_into().unwrap());
        let address = u64::from_le_bytes(bytes[8..16].try_into().unwrap()) as usize;
        let flags = u32::from_le_bytes(bytes[16..20].try_into().unwrap());
        if value > u32::MAX as u64 || bytes[20..] != [0; 4] {
            return Err(EINVAL);
        }
        Ok(Self {
            address,
            value: value as u32,
            private: scope(flags)?,
        })
    }
}

fn requeue(k: &Kernel<'_>, a: [usize; 6]) -> Result<[usize; 6]> {
    if a[1] as u32 != 0 {
        return Err(EINVAL);
    }
    let src = Word::read(k, a[0])?;
    let dst = Word::read(k, a[0].checked_add(24).ok_or(14)?)?;
    if src.private != dst.private {
        return Err(EINVAL);
    }
    Ok([
        src.address,
        (CMP_REQUEUE | src.private) as usize,
        a[2],
        a[3],
        dst.address,
        src.value as usize,
    ])
}

impl Kernel<'_> {
    pub(crate) fn typed_futex(&mut self, num: usize, a: [usize; 6]) -> Result<usize> {
        // A parked wait already owns this turn, including a timeout or
        // a completed wake. Do not reacquire descriptors on its behalf.
        if self.task().pending.futex.is_some() {
            return self.futex(a);
        }
        let request = match num {
            454 | 455 => single(num, a)?,
            456 => requeue(self, a)?,
            _ => return Err(38),
        };
        if num == 454 && a[2] as u32 == 0 {
            prepare(self, request, memory::USER_LIMIT)?;
            return Ok(0);
        }
        self.futex(request)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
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
