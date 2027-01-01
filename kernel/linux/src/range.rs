//! Checked byte geometry and the exact 4 KiB page walk used by user copies.

#[cfg(any(feature = "bootstrap", keruba_runtime))]
const _: () = assert!(usize::BITS == 64);

macro_rules! range_source {
    ($data:ident, $step:ident) => {
        $data! {
            pub(super) const PAGE_SIZE: usize = 4096;
            pub(super) const LOW_END: usize = 0x4000_0000;
            // The shared proof also models 32-bit usize. The bootstrap
            // build above requires the 64-bit layout.
            #[cfg(any(feature = "bootstrap", keruba_runtime))]
            pub(super) const HIGH_START: usize = if usize::BITS == 64 {
                0x1_0000_0000u64 as usize
            } else {
                LOW_END
            };
            // The default layout has no upper user segment.
            #[cfg(not(any(feature = "bootstrap", keruba_runtime)))]
            pub(super) const HIGH_START: usize = LOW_END;
            #[cfg(not(any(feature = "bootstrap", keruba_runtime)))]
            pub(super) const LIMIT: usize = LOW_END;
            #[cfg(keruba_runtime)]
            pub(super) const LIMIT: usize = if usize::BITS == 64 {
                0x11_0000_0000u64 as usize
            } else {
                LOW_END
            };
            #[cfg(feature = "bootstrap")]
            pub(super) const LIMIT: usize = if usize::BITS == 64 {
                0x2_0000_0000u64 as usize
            } else {
                LOW_END
            };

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
            /// Nonempty requests must fit in one user segment.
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
                let end = addr + len;
                if addr < HIGH_START && LOW_END < end {
                    return Plan::Invalid;
                }
                Plan::Pages(Walk { next: (addr / PAGE_SIZE) * PAGE_SIZE, end })
            }
        }

        $step! {
            /// Return the next overlapping page, preserving a single page stride.
            #[inline]
            pub(super) fn next_page(walk: Walk) -> (out: Option<(usize, Walk)>)
            [
                requires valid_walk(walk),
                ensures match out {
                    Some((page, tail)) => walk.next < walk.end
                        && page == walk.next
                        && user_page(page)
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
