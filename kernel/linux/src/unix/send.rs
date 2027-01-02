//! Admission and ring spans shared by ordinary local sends and Verus.
//! The queue head is an index in the physical ring. The queued depth and
//! receive limit both fit the ring, even when that limit is reduced below
//! the current depth.
macro_rules! unix_send_source {
    ($data:ident, $step:ident) => {
        $data! {
            pub(super) const AGAIN: i32 = 11;
            pub(super) const TOO_LARGE: i32 = 90;

            #[derive(Clone, Copy)]
            pub(super) struct SendRequest {
                pub(super) buffer: usize,
                pub(super) head: usize,
                pub(super) queued: usize,
                pub(super) capacity: usize,
                pub(super) length: usize,
                pub(super) packet: bool,
                pub(super) nonblock: bool,
                pub(super) can_record: bool,
            }

            pub(super) struct SendPlan {
                pub(super) size: usize,
                pub(super) tail: usize,
                pub(super) first: usize,
                pub(super) next_queued: usize,
            }
        }

        $step! {
            pub(super) fn send_plan(request: SendRequest)
                -> (out: Result<Option<SendPlan>, i32>)
            [requires valid(request), ensures matches_plan(request, out),]
            {
                let SendRequest {
                    buffer, head, queued, capacity, length, packet, nonblock, can_record,
                } = request;
                if packet && length > capacity {
                    return Err(TOO_LARGE);
                }
                if !packet && length == 0 {
                    return Ok(None);
                }
                // A shrunken receive buffer can be below the queued depth.
                let free = capacity.saturating_sub(queued);
                let whole = packet || (!nonblock && length <= capacity);
                let size = length.min(free);
                if !can_record || (whole && size != length) || (size == 0 && length != 0) {
                    return Err(AGAIN);
                }

                // Compute the wrapped tail without first adding two offsets.
                let to_wrap = buffer - head;
                let tail = if queued < to_wrap {
                    head + queued
                } else {
                    queued - to_wrap
                };
                let first = size.min(buffer - tail);
                Ok(Some(SendPlan {
                    size,
                    tail,
                    first,
                    next_queued: queued + size,
                }))
            }
        }
    };
}

macro_rules! data {
    ($($item:tt)*) => { $($item)* };
}

macro_rules! step {
    ($vis:vis fn $name:ident ($($args:tt)*) -> ($out:ident : $ret:ty)
     [$($contract:tt)*] $body:block) => {
        $vis fn $name($($args)*) -> $ret $body
    };
}

unix_send_source!(data, step);
