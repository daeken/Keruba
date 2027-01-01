//! A caught signal consumes the saved enrollment on both paths. The
//! native call number has already been decoded into the common ABI.
macro_rules! restart_source {
    ($step:ident, $facts:ident) => {
        $step! {
            pub(super) fn allowed(number: Option<usize>, flags: u64, untimed: bool) -> (out: bool)
            [ensures out == restart_spec(number, flags, untimed),]
            {
                if flags & SA_RESTART == 0 {
                    return false;
                }
                let num = match number {
                    None => return false,
                    Some(value) => value,
                };
                // The typed wait accepts only absolute deadlines. The
                // older futex ABI restarts only untimed waits.
                if num == 98 {
                    return untimed;
                }
                // Locks, transfers, child waits and socket operations.
                num == 455 || matches!(num,
                    25 | 32 | 63..=71 | 95 | 202 | 203 | 206 | 207 | 211 | 212 | 242 | 260 | 269)
            }
        }

        $step! {
            pub(super) fn interrupt(slot: &mut Option<Wait>, number: Option<usize>, flags: u64)
                -> (out: bool)
            [
                ensures
                    final(slot).is_none(),
                    out == restart_spec(number, flags,
                        old(slot).is_some() && old(slot).unwrap().deadline.is_none()),
            ]
            {
                let untimed = cancel(slot);
                allowed(number, flags, untimed)
            }
        }

        // The saved number is the native syscall number, even if decoding
        // chose a different common operation for the restart decision.
        $step! {
            pub(super) fn restore_interrupted(
                pc: &mut usize, x: &mut [usize; 31], x86: bool, number: usize,
                args: [usize; 6], errno: Option<i32>,
            ) -> (out: Result<(), i32>)
            [
                ensures register_update(*old(pc), old(x)@, *final(pc), final(x)@,
                                        x86, number, args, errno, out),
            ]
            {
                if let Some(error) = errno {
                    $facts! { negated_word(error); }
                    x[0] = (-(error as i64)) as usize;
                    return Ok(());
                }
                if x86 {
                    *pc = pc.checked_sub(2).ok_or(14)?;
                    x[0] = number;
                    x[1..7].copy_from_slice(&args);
                } else {
                    *pc = pc.checked_sub(4).ok_or(14)?;
                    x[8] = number;
                    x[..6].copy_from_slice(&args);
                }
                Ok(())
            }
        }
    };
}

macro_rules! native_step {
    ($vis:vis fn $name:ident ($($args:tt)*) -> ($out:ident : $ret:ty)
        [$($contract:tt)*] $body:block) => {
        $vis fn $name($($args)*) -> $ret $body
    };
}

macro_rules! no_facts {
    ($($proof:tt)*) => {};
}

use super::{SA_RESTART, Wait, cancel};
restart_source!(native_step, no_facts);
