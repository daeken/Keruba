//! The part of a futex wait that runs once the word and any timeout have
//! been copied in. CPU 0 owns the sequence counter and the calling slot.
//! Verus expands these same types and transitions with contracts enabled.

macro_rules! wait_source {
    ($data:ident, $step:ident) => {
        $data! { Clock { monotonic: u64, offset: u64, } }
        $data! { Deadline { nanos: u64, realtime: bool, } }
        $data! {
            Request {
                identity: Identity,
                bits: u32,
                expected: u32,
                timeout: Option<u64>,
                absolute: bool,
                realtime: bool,
            }
        }
        $data! {
            Wait {
                identity: Identity,
                sequence: u64,
                bits: u32,
                deadline: Option<Deadline>,
                result: Option<Result<usize, i32>>,
            }
        }

        $step! {
            pub(super) fn expire(wait: &mut Wait, now: Clock) -> (out: ())
            [ensures *final(wait) == at_time(*old(wait), now),]
            {
                if wait.result.is_none() {
                    if let Some(deadline) = wait.deadline {
                        let clock = if deadline.realtime {
                            now.monotonic.saturating_add(now.offset)
                        } else {
                            now.monotonic
                        };
                        if clock >= deadline.nanos {
                            wait.result = Some(Err(TIMEOUT));
                        }
                    }
                }
            }
        }

        $step! {
            pub(super) fn enroll(slot: &mut Option<Wait>, last: &mut u64, request: Request,
                                 observed: u32, now: Clock) -> (out: Result<usize, i32>)
            [
                requires old(slot).is_none(),
                ensures
                    enrollment(*old(last), request, observed, now)
                        == (*final(slot), *final(last), out),
                    final(slot).is_some() ==> *final(last) as int == *old(last) as int + 1,
                    final(slot).is_none() ==> *final(last) == *old(last),
            ]
            {
                if observed != request.expected {
                    return Err(AGAIN);
                }
                let sequence = match last.checked_add(1) {
                    Some(next) => next,
                    None => return Err(AGAIN),
                };
                let deadline = match request.timeout {
                    None => None,
                    Some(nanos) => Some(Deadline {
                        nanos: if request.absolute { nanos } else { now.monotonic.saturating_add(nanos) },
                        realtime: request.realtime,
                    }),
                };
                let mut wait = Wait {
                    identity: request.identity,
                    sequence,
                    bits: request.bits,
                    deadline,
                    result: None,
                };
                expire(&mut wait, now);
                if let Some(done) = wait.result {
                    return done;
                }
                *last = sequence;
                *slot = Some(wait);
                Err(RETRY)
            }
        }

        $step! {
            pub(super) fn resume(slot: &mut Option<Wait>, now: Clock) -> (out: Result<usize, i32>)
            [
                requires old(slot).is_some(),
                ensures
                    (*final(slot), out) == resumed(old(slot).unwrap(), now),
                    final(slot).is_some() ==> *final(slot) == *old(slot),
            ]
            {
                let mut wait = slot.unwrap();
                expire(&mut wait, now);
                if let Some(done) = wait.result {
                    *slot = None;
                    return done;
                }
                Err(RETRY)
            }
        }

        $step! {
            pub(super) fn cancel(slot: &mut Option<Wait>) -> (out: bool)
            [
                ensures final(slot).is_none(),
                    out == (old(slot).is_some() && old(slot).unwrap().deadline.is_none()),
            ]
            {
                match slot.take() {
                    None => false,
                    Some(wait) => wait.deadline.is_none(),
                }
            }
        }
    };
}

macro_rules! native_data {
    ($name:ident { $($field:ident: $ty:ty,)* }) => {
        #[derive(Clone, Copy)]
        pub(crate) struct $name { $(pub(super) $field: $ty,)* }
    };
}

macro_rules! native_step {
    ($vis:vis fn $name:ident ($($args:tt)*) -> ($out:ident : $ret:ty)
        [$($contract:tt)*] $body:block) => {
        $vis fn $name($($args)*) -> $ret $body
    };
}

use super::{AGAIN, Identity, RETRY, TIMEOUT};
wait_source!(native_data, native_step);

#[cfg(test)]
mod tests {
    use super::*;
    use crate::resources::Key;

    fn clock(monotonic: u64, offset: u64) -> Clock {
        Clock { monotonic, offset }
    }

    fn request(timeout: Option<u64>) -> Request {
        Request {
            identity: Identity::Address(Key::NONE, 0x1234, true),
            bits: 5,
            expected: 19,
            timeout,
            absolute: false,
            realtime: false,
        }
    }

    #[test]
    fn mismatch_timeout_and_exhaustion_never_consume_a_slot_or_wrap() {
        let mut slot = None;
        let mut last = u64::MAX - 1;
        let now = clock(4, 0);
        let expired = request(Some(0));
        assert_eq!(enroll(&mut slot, &mut last, expired, 18, now), Err(AGAIN));
        assert_eq!(enroll(&mut slot, &mut last, expired, 19, now), Err(TIMEOUT));
        assert!(slot.is_none());
        assert_eq!(last, u64::MAX - 1);
        let wait = request(None);
        assert_eq!(enroll(&mut slot, &mut last, wait, 19, now), Err(RETRY));
        assert_eq!(slot.unwrap().sequence, u64::MAX);
        assert!(cancel(&mut slot));
        assert_eq!(enroll(&mut slot, &mut last, wait, 19, now), Err(AGAIN));
        assert!(slot.is_none());
        assert_eq!(last, u64::MAX);
    }

    #[test]
    fn a_retry_never_extends_a_relative_deadline_or_observes_the_realtime_offset() {
        let mut slot = None;
        let mut last = 12;
        assert_eq!(
            enroll(
                &mut slot,
                &mut last,
                request(Some(4)),
                19,
                clock(2, u64::MAX)
            ),
            Err(RETRY)
        );
        assert_eq!(resume(&mut slot, clock(5, u64::MAX)), Err(RETRY));
        assert_eq!(slot.unwrap().sequence, 13);
        assert_eq!(slot.unwrap().deadline.unwrap().nanos, 6);
        assert_eq!(resume(&mut slot, clock(6, 0)), Err(TIMEOUT));
        assert!(slot.is_none());
        assert_eq!(
            enroll(
                &mut slot,
                &mut last,
                request(Some(u64::MAX)),
                19,
                clock(8, 0)
            ),
            Err(RETRY)
        );
        assert_eq!(slot.unwrap().deadline.unwrap().nanos, u64::MAX);
        assert!(!cancel(&mut slot));
        assert!(slot.is_none());
    }

    #[test]
    fn cancellation_reports_an_untimed_wait_and_clears_the_slot() {
        let mut slot = None;
        let mut last = 0;
        for (absolute, realtime) in [(false, false), (true, false), (true, true)] {
            for timeout in [None, Some(99)] {
                let mut req = request(timeout);
                req.absolute = absolute;
                req.realtime = realtime;
                assert_eq!(
                    enroll(&mut slot, &mut last, req, 19, clock(1, 7)),
                    Err(RETRY)
                );
                assert_eq!(cancel(&mut slot), timeout.is_none());
                assert!(slot.is_none());
                assert!(!cancel(&mut slot));
            }
        }
    }

    #[test]
    fn a_result_already_published_wins_even_if_the_clock_changes_before_resume() {
        let mut slot = None;
        let mut last = 0;
        let mut req = request(Some(u64::MAX));
        req.absolute = true;
        req.realtime = true;
        for result in [Some(Ok(0)), Some(Err(TIMEOUT)), None] {
            assert_eq!(
                enroll(&mut slot, &mut last, req, 19, clock(1, 7)),
                Err(RETRY)
            );
            let wait = slot.as_mut().unwrap();
            assert!(wait.deadline.is_some());
            wait.result = result;
            let later = clock(1, u64::MAX);
            expire(wait, later);
            assert_eq!(
                resume(&mut slot, clock(2, 7)),
                result.unwrap_or(Err(TIMEOUT))
            );
            assert!(slot.is_none());
            assert!(!cancel(&mut slot));
        }
        assert_eq!(last, 3);
    }
}
