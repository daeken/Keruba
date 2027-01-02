//! Executable first-fit bounds and cursor updates shared with Verus.
macro_rules! placement_source {
    ($data:ident, $step:ident) => {
        $data! {
            pub(super) const PAGE: usize = 4096;
        }

        $step! {
            pub(super) fn last_start(end: usize, bytes: usize) -> (out: Option<usize>)
            [ensures match out {
                Some(last) => last as int + bytes as int == end as int,
                None => end < bytes,
            },]
            {
                end.checked_sub(bytes)
            }
        }

        $step! {
            pub(super) fn probe_end(candidate: usize, last: usize, bytes: usize) -> (out: Option<usize>)
            [
                requires page(candidate as int), page(bytes as int), bytes > 0,
                    last as int + bytes as int <= usize::MAX as int,
                ensures match out {
                    Some(end) => candidate <= last && end as int == candidate as int + bytes as int
                        && page(end as int),
                    None => candidate > last,
                },
            ]
            {
                if candidate <= last {
                    Some(candidate + bytes)
                } else {
                    None
                }
            }
        }

        $step! {
            pub(super) fn advance(prefix: &mut usize, hit: usize) -> (next: usize)
            [
                requires *old(prefix) <= hit, page(hit as int),
                    hit as int + PAGE as int <= usize::MAX as int,
                ensures next as int == hit as int + PAGE as int, page(next as int),
                    *final(prefix) == if *old(prefix) == hit { next } else { *old(prefix) },
            ]
            {
                let next = hit + PAGE;
                if hit == *prefix {
                    *prefix = next;
                }
                next
            }
        }

        $step! {
            pub(super) fn reopen(prefix: usize, start: usize) -> (out: usize)
            [ensures out == if prefix <= start { prefix } else { start },]
            {
                prefix.min(start)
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
        #[inline]
        $vis fn $name($($args)*) -> $ret $body
    };
}

placement_source!(data, step);
