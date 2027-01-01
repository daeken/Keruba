//! Checked byte geometry and the exact 4 KiB page walk used by user copies.

macro_rules! range_source {
    ($data:ident, $step:ident) => {
        $data! {
            pub(super) const PAGE_SIZE: usize = 4096;
            #[cfg(not(all(keruba_x86, feature = "bootstrap")))]
            pub(super) const LIMIT: usize = 0x4000_0000;
            #[cfg(all(keruba_x86, feature = "bootstrap"))]
            pub(super) const LIMIT: usize = 0x2_0000_0000;

            #[derive(Clone, Copy, Debug, PartialEq, Eq)]
            pub(super) enum Plan {
                Empty,
                Invalid,
                Pages(Walk),
            }

            #[derive(Clone, Copy, Debug, PartialEq, Eq)]
            pub(super) struct Walk {
                next: usize,
                end: usize,
            }
        }

        $step! {
            /// Normalize half-open user bytes to their first overlapping page.
            /// Zero bytes use no address, even when the address is out of range.
            #[inline]
            pub(super) fn plan(addr: usize, len: usize) -> (out: Plan)
            [
                ensures
                    out == expected_plan(addr, len),
                    match out {
                        Plan::Pages(walk) => valid_walk(walk)
                            && walk.next <= addr
                            && (addr as int) < walk.next as int + PAGE_SIZE as int
                            && walk.next < walk.end,
                        _ => true,
                    },
            ]
            {
                if len == 0 {
                    return Plan::Empty;
                }
                if addr > LIMIT || len > LIMIT - addr {
                    return Plan::Invalid;
                }
                Plan::Pages(Walk {
                    next: (addr / PAGE_SIZE) * PAGE_SIZE,
                    end: addr + len,
                })
            }
        }

        $step! {
            /// Return the next overlapping page, preserving a single page stride.
            #[inline]
            pub(super) fn next_page(walk: Walk) -> (out: Option<(usize, Walk)>)
            [
                requires
                    0 < walk.end <= LIMIT,
                    walk.next <= LIMIT,
                    walk.next as int % PAGE_SIZE as int == 0,
                ensures match out {
                    Some((page, tail)) => walk.next < walk.end
                        && page == walk.next
                        && valid_walk(tail)
                        && tail.end == walk.end
                        && tail.next as int == walk.next as int + PAGE_SIZE as int,
                    None => walk.next >= walk.end,
                    },
            ]
            {
                if walk.next >= walk.end {
                    return None;
                }
                let page = walk.next;
                Some((page, Walk { next: page + PAGE_SIZE, end: walk.end }))
            }
        }
    };
}

macro_rules! range_data {
    ($($item:tt)*) => { $($item)* };
}

macro_rules! range_step {
    ($(#[$attr:meta])* $vis:vis fn $name:ident ($($args:tt)*) -> ($result:ident : $ret:ty)
        [$($contracts:tt)*] $body:block) => {
        $(#[$attr])* $vis fn $name($($args)*) -> $ret $body
    };
}

range_source!(range_data, range_step);
