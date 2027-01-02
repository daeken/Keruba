//! Prove the executable send admission and ring slices used by Queue::send.
#![no_std]
#![allow(dead_code)]

#[macro_use]
#[path = "../../kernel/linux/src/unix/send.rs"]
mod production;

mod checked {
    use vstd::prelude::*;

    macro_rules! checked_data {
        ($($item:tt)*) => { verus! { $($item)* } };
    }

    macro_rules! checked_step {
        ($vis:vis fn $name:ident ($($args:tt)*) -> ($out:ident : $ret:ty)
         [$($contract:tt)*] $body:block) => {
            verus! {
                fn $name($($args)*) -> ($out : $ret)
                    $($contract)*
                    $body
            }
        };
    }

    unix_send_source!(checked_data, checked_step);

    verus! {

    spec fn valid(req: SendRequest) -> bool {
        req.head < req.buffer && req.queued <= req.buffer && req.capacity <= req.buffer
    }

    spec fn room(req: SendRequest) -> int {
        if req.capacity > req.queued {
            req.capacity as int - req.queued as int
        } else {
            0
        }
    }

    // A packet preserves its boundary even with an empty payload. A blocking
    // stream must wait for the entire request if it fits its configured capacity.
    spec fn admitted(req: SendRequest) -> Result<Option<int>, i32> {
        let length = req.length as int;
        if req.packet {
            if req.length > req.capacity {
                Err(TOO_LARGE)
            } else if !req.can_record || length > room(req) {
                Err(AGAIN)
            } else {
                Ok(Some(length))
            }
        } else if length == 0 {
            Ok(None)
        } else if !req.can_record || room(req) == 0
            || (!req.nonblock && req.length <= req.capacity && length > room(req))
        {
            Err(AGAIN)
        } else if length <= room(req) {
            Ok(Some(length))
        } else {
            Ok(Some(room(req)))
        }
    }

    spec fn append_position(req: SendRequest) -> int {
        let end = req.head as int + req.queued as int;
        if end < req.buffer as int { end } else { end - req.buffer as int }
    }

    spec fn matches_plan(req: SendRequest, out: Result<Option<SendPlan>, i32>) -> bool {
        match (admitted(req), out) {
            (Err(expected), Err(actual)) => actual == expected,
            (Ok(None), Ok(None)) => true,
            (Ok(Some(n)), Ok(Some(plan))) => {
                let head = req.head as int;
                let buffer = req.buffer as int;
                let tail = plan.tail as int;
                let first = plan.first as int;
                &&& plan.size as int == n
                &&& 0 <= n <= req.length as int
                &&& plan.next_queued as int == req.queued as int + n
                &&& plan.next_queued <= req.buffer
                &&& tail == append_position(req)
                &&& 0 <= tail < buffer
                &&& first == if n <= buffer - tail { n } else { buffer - tail }
                &&& 0 <= first <= n
                &&& tail + first <= buffer
                // When the used interval already wrapped, all of the append
                // stays in its free gap. Otherwise a prefix can wrap into
                // the space before the existing head.
                &&& if tail < head { first == n && tail + n <= head } else { n - first <= head }
            },
            _ => false,
        }
    }

    }
}
