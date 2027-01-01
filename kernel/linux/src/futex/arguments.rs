//! Prepare one new futex request on the current VM. The input adapter can
//! read user values, resolve identities and update a wake-op word. It
//! cannot see the queues. No user pointer is retained for a retry.

use super::selection::{expire_all, wake_many};
use super::{AGAIN, Clock, Identity, Request, enroll, transfer, wake};
use crate::{TASKS, Task};

pub(super) trait Inputs {
    fn descriptor(&mut self, address: usize) -> Result<Descriptor, i32>;
    fn word(&mut self, address: usize) -> Result<u32, i32>;
    fn store(&mut self, address: usize, value: u32) -> Result<(), i32>;
    fn timespec(&mut self, address: usize) -> Result<u64, i32>;
    fn key(&self, address: usize, private: bool) -> Identity;
}

macro_rules! argument_source {
    ($vis:vis $items:ident, $step:ident, $facts:ident) => {
        $items! {
            $vis const PRIVATE: u32 = 128;
            $vis const REALTIME: u32 = 256;
            $vis const WAIT: u32 = 0;
            $vis const WAKE: u32 = 1;
            $vis const REQUEUE: u32 = 3;
            $vis const CMP_REQUEUE: u32 = 4;
            $vis const WAKE_OP: u32 = 5;
            $vis const WAIT_BITSET: u32 = 9;
            $vis const WAKE_BITSET: u32 = 10;

            $vis enum Prepared {
                Wait(Request, u32),
                Wake(Identity, u32, usize),
                Requeue(Identity, Identity, usize, usize),
                WakeOp(Identity, Identity, usize, usize),
            }
        }

        $step! {
            pub(super) fn operation(address: usize, flags: u32, bits: u32) -> (out: Result<u32, i32>)
            [ensures out == operation_spec(address, flags, bits),]
            {
                $facts! { flag_parts(flags); aligned_word(address); }
                let op = flags & !(PRIVATE | REALTIME);
                if !(op == WAIT || op == WAKE || op == REQUEUE || op == CMP_REQUEUE
                    || op == WAKE_OP || op == WAIT_BITSET || op == WAKE_BITSET)
                    || flags & REALTIME != 0 && op != WAIT_BITSET
                {
                    return Err(38);
                }
                if address & 3 != 0 || (op == WAIT_BITSET || op == WAKE_BITSET) && bits == 0 {
                    return Err(22);
                }
                Ok(op)
            }
        }

        // Linux removes the first match before comparing against the
        // signed limit. A disabled second wake uses a true zero instead.
        $step! {
            fn wake_limit(value: usize) -> (out: usize)
            [ensures out == wake_count(value as u32),]
            {
                $facts! { count_sign(value); }
                let count = value as i32;
                if count < 1 { 1usize } else { count as usize }
            }
        }

        $step! {
            fn requeue_input<O: Inputs>(ops: &mut O, a: [usize; 6], limit: usize,
                                        private: bool, compare: bool) -> (out: Result<Prepared, i32>)
            [
                ensures
                    final(ops).input() == old(ops).input(),
                    (out, final(ops).reads()) == requeue_spec(old(ops).input(), old(ops).reads(),
                        a, limit, private, compare),
            ]
            {
                let from = a[0];
                let to = a[4];
                let wake = a[2] as i32;
                let moves = a[3] as i32;
                $facts! { aligned_word(to); count_sign(a[2]); count_sign(a[3]); }
                if wake < 0 || moves < 0 || to & 3 != 0 {
                    return Err(22);
                }
                if from >= limit || to >= limit {
                    return Err(14);
                }
                if !private {
                    ops.word(to)?;
                }
                if !private || compare {
                    let observed = ops.word(from)?;
                    if compare && observed != a[5] as u32 {
                        return Err(AGAIN);
                    }
                }
                Ok(Prepared::Requeue(ops.key(from, private), ops.key(to, private),
                                     wake as usize, moves as usize))
            }
        }

        $step! {
            pub(super) fn prepare<O: Inputs>(ops: &mut O, a: [usize; 6], limit: usize)
                -> (out: Result<Prepared, i32>)
            [
                ensures
                    final(ops).input() == old(ops).input(),
                    (out, final(ops).reads()) == prepare_spec(old(ops).input(), old(ops).reads(), a, limit),
            ]
            {
                let address = a[0];
                let flags = a[1] as u32;
                let value = a[2];
                let mask = a[5] as u32;
                $facts! { flag_parts(flags); }
                let command = flags & !(PRIVATE | REALTIME);
                // Linux copies a wait's optional timespec before validating
                // the address or mask. Requeue uses this register as a count.
                let timeout = if a[3] != 0 && (command == WAIT || command == WAIT_BITSET) {
                    Some(ops.timespec(a[3])?)
                } else {
                    None
                };
                let op = operation(address, flags, mask)?;
                let private = flags & PRIVATE != 0;
                if op == REQUEUE || op == CMP_REQUEUE {
                    return requeue_input(ops, a, limit, private, op == CMP_REQUEUE);
                }
                if op == WAKE_OP {
                    return wake_op_input(ops, a, limit, private);
                }
                let bits = if op == WAIT_BITSET || op == WAKE_BITSET { mask } else { u32::MAX };
                if op == WAKE || op == WAKE_BITSET {
                    if private {
                        // Private keys survive permission changes. A word
                        // aligned below the page-aligned limit fits in full.
                        if address >= limit {
                            return Err(14);
                        }
                    } else {
                        ops.word(address)?;
                    }
                    let count = wake_limit(value);
                    return Ok(Prepared::Wake(ops.key(address, private), bits, count));
                }
                let observed = ops.word(address)?;
                let request = Request {
                    identity: ops.key(address, private),
                    bits,
                    expected: value as u32,
                    timeout,
                    absolute: op == WAIT_BITSET,
                    realtime: flags & REALTIME != 0,
                };
                Ok(Prepared::Wait(request, observed))
            }
        }

        // Consume the prepared value once. The dispatcher cannot consult
        // the original arguments, look up a mapping or sample another clock.
        $step! {
            pub(super) fn apply(tasks: &mut [Task; TASKS], last: &mut u64, slot: usize,
                                prepared: Result<Prepared, i32>, now: Clock)
                -> (out: Result<usize, i32>)
            [
                requires slot < TASKS, old(tasks)[slot as int].pending.futex.is_none(),
                ensures
                    applied(old(tasks)@, final(tasks)@, *old(last), *final(last), slot,
                            prepared, now, out),
            ]
            {
                match prepared? {
                    Prepared::Wait(request, observed) => {
                        enroll(&mut tasks[slot].pending.futex, last, request, observed, now)
                    }
                    Prepared::Wake(key, mask, count) => Ok(wake(tasks, key, mask, count, now)),
                    Prepared::WakeOp(one, two, first, second) => {
                        Ok(wake_op_queues(tasks, one, two, first, second, now))
                    }
                    Prepared::Requeue(source, destination, count, moves) => {
                        transfer(tasks, last, source, destination, count, moves, now)
                    }
                }
            }
        }
    };
}

macro_rules! native_items {
    ($($tokens:tt)*) => { $($tokens)* };
}

macro_rules! native_step {
    ($vis:vis fn $name:ident $(<$t:ident : $bound:ident>)? ($($args:tt)*) -> ($out:ident : $ret:ty)
        [$($contract:tt)*] $body:block) => {
        $vis fn $name $(<$t: $bound>)? ($($args)*) -> $ret $body
    };
}

macro_rules! native_facts {
    ($($body:tt)*) => {};
}

argument_source!(pub(super) native_items, native_step, native_facts);
wake_op_source!(native_step, native_facts);
typed_source!(pub(super) native_items, native_step, native_facts);

#[cfg(test)]
mod tests {
    use super::*;
    use crate::resources::Key;
    use std::vec::Vec;

    const SOURCE: usize = 0x4000;
    const TARGET: usize = 0x5000;
    const LIMIT: usize = 0x6000;
    const HIGH: usize = 7usize << 32;

    #[derive(Default)]
    struct Input {
        reads: Vec<usize>,
        writes: Vec<(usize, u32)>,
    }

    impl Inputs for Input {
        fn descriptor(&mut self, _: usize) -> Result<Descriptor, i32> {
            panic!("unexpected requeue descriptor in a legacy operation")
        }

        fn word(&mut self, address: usize) -> Result<u32, i32> {
            self.reads.push(address);
            match address {
                SOURCE => Ok(17),
                TARGET => Ok(32),
                _ => Err(14),
            }
        }

        fn store(&mut self, address: usize, value: u32) -> Result<(), i32> {
            self.writes.push((address, value));
            if address == TARGET { Ok(()) } else { Err(14) }
        }

        fn timespec(&mut self, address: usize) -> Result<u64, i32> {
            self.reads.push(address);
            if address == TARGET { Ok(52) } else { Err(14) }
        }

        fn key(&self, address: usize, private: bool) -> Identity {
            Identity::Address(Key::NONE, address, private)
        }
    }

    fn encoding(op: u32, value: i32, cmp: u32, arg: i32) -> u32 {
        (op << 28) | (cmp << 24) | ((value as u32 & 4095) << 12) | (arg as u32 & 4095)
    }

    #[test]
    fn wake_operation_decodes_two_signed_fields_and_compares_the_original_word() {
        for i in -2048..2048 {
            let op = encoding(0, i, 0, -1 - i);
            assert_eq!(updated(op, 111), Ok(i as u32));
            assert_eq!(compare_old(op, (-1 - i) as u32), Ok(true));
            assert_eq!(compare_old(op, i as u32), Ok(false));
        }
        for i in [0, 1, 19, 31, 32, -1] {
            assert_eq!(updated(encoding(8, i, 0, 0), 0), Ok(1u32 << (i & 31)));
        }
        assert_eq!(updated(encoding(1, 1, 0, 0), u32::MAX), Ok(0));
        assert_eq!(updated(encoding(1, -1, 0, 0), 0), Ok(u32::MAX));
        for (op, expected) in [(0, 6), (1, 9), (2, 7), (3, 1), (4, 5)] {
            assert_eq!(updated(encoding(op, 6, 0, 0), 3), Ok(expected));
        }
        for l in [i32::MIN, -5, -3, 0, i32::MAX] {
            let r = -3;
            for (cmp, wanted) in [l == r, l != r, l < r, l <= r, l > r, l >= r]
                .into_iter()
                .enumerate()
            {
                assert_eq!(
                    compare_old(encoding(0, 19, cmp as u32, r), l as u32),
                    Ok(wanted)
                );
            }
        }
    }

    #[test]
    fn wake_operation_finishes_the_store_before_decoding_the_comparison() {
        let mut ops = Input::default();
        let req = |dest, op, cmp| {
            [
                SOURCE,
                (PRIVATE | WAKE_OP) as usize,
                2,
                HIGH | 4,
                dest,
                HIGH | encoding(op, -3, cmp, 32) as usize,
            ]
        };
        assert!(matches!(
            prepare(&mut ops, req(TARGET + 1, 0, 0), LIMIT),
            Err(22)
        ));
        assert!(matches!(
            prepare(&mut ops, req(LIMIT, 0, 0), LIMIT),
            Err(14)
        ));
        assert!(ops.reads.is_empty());
        assert!(matches!(
            prepare(&mut ops, req(TARGET, 7, 0), LIMIT),
            Err(38)
        ));
        assert!(ops.writes.is_empty());
        assert!(matches!(
            prepare(&mut ops, req(TARGET, 1, 6), LIMIT),
            Err(38)
        ));
        assert_eq!(ops.writes, [(TARGET, 29)]);
        assert!(matches!(
            prepare(&mut ops, req(SOURCE, 0, 6), LIMIT),
            Err(14)
        ));
        for (cmp, limit) in [(0, 4), (1, 0)] {
            ops.reads.clear();
            let Ok(Prepared::WakeOp(one, two, 2, count)) =
                prepare(&mut ops, req(TARGET, 1, cmp), LIMIT)
            else {
                panic!("expected two wake decisions")
            };
            assert!(one == ops.key(SOURCE, true) && two == ops.key(TARGET, true));
            assert_eq!(ops.reads, [TARGET]);
            assert_eq!(count, limit);
        }
    }

    #[test]
    fn wait_register_widths_mask_and_clock_reach_the_enrollment_request() {
        let mut input = Input::default();
        let op = HIGH | (WAIT_BITSET | REALTIME | PRIVATE) as usize;
        let a = [SOURCE, op, HIGH | 21, TARGET, LIMIT, HIGH | 2];
        let Ok(Prepared::Wait(req, word)) = prepare(&mut input, a, LIMIT) else {
            panic!("expected a wait request");
        };
        assert_eq!(input.reads, [TARGET, SOURCE]);
        assert!(req.identity == input.key(SOURCE, true));
        assert!(req.realtime && req.absolute);
        assert_eq!(
            (word, req.expected, req.bits, req.timeout),
            (17, 21, 2, Some(52))
        );
    }

    #[test]
    fn signed_wake_count_and_private_range_are_checked_without_user_reads() {
        let mut input = Input::default();
        let op = (WAKE | PRIVATE) as usize;
        for (value, expected) in [
            (0, 1),
            (HIGH | 2, 2),
            (0x7fff_ffff, 0x7fff_ffff),
            (0x8000_0000, 1),
            (usize::MAX, 1),
        ] {
            let a = [LIMIT - 4, op, value, LIMIT, LIMIT, 0];
            let Ok(Prepared::Wake(key, bits, count)) = prepare(&mut input, a, LIMIT) else {
                panic!("expected a wake request");
            };
            assert!(key == input.key(LIMIT - 4, true));
            assert_eq!((bits, count), (u32::MAX, expected));
        }
        assert!(matches!(
            prepare(&mut input, [LIMIT, op, 1, 0, 0, 0], LIMIT),
            Err(14)
        ));
        assert!(input.reads.is_empty());
    }

    #[test]
    fn compare_requeue_checks_destination_before_source_and_never_reads_a_private_destination() {
        let req = |op, to| [SOURCE, op as usize, HIGH | 1, HIGH | 3, to, HIGH | 17];
        let mut input = Input::default();
        let bad = req(CMP_REQUEUE, TARGET + 4);
        assert!(matches!(prepare(&mut input, bad, LIMIT), Err(14)));
        assert_eq!(input.reads, [TARGET + 4]);
        for private in [false, true] {
            input.reads.clear();
            let flags = if private {
                CMP_REQUEUE | PRIVATE
            } else {
                CMP_REQUEUE
            };
            let ready = prepare(&mut input, req(flags, TARGET), LIMIT);
            let Ok(Prepared::Requeue(from, to, 1, 3)) = ready else {
                panic!("expected a requeue request");
            };
            assert!(from == input.key(SOURCE, private) && to == input.key(TARGET, private));
            assert_eq!(input.reads, [TARGET, SOURCE][usize::from(private)..]);
        }
    }
}
