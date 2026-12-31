//! AArch64 shared file-cache geometry, used by the kernel and its linked proof.

macro_rules! shared_cache_source {
    ($data:ident, $step:ident) => {
        $data! {
            pub(super) const PAGE: usize = 4096;
            pub(super) const BASE_START: usize = 0x4e00_0000;
            pub(super) const BASE_PAGES: usize = 4096;
            pub(super) const BASE_END: usize = BASE_START + BASE_PAGES * PAGE;
            pub(super) const EXTRA_START: usize = 0x4820_0000;
            pub(super) const EXTRA_PAGES: usize = 7680;
            pub(super) const EXTRA_END: usize = EXTRA_START + EXTRA_PAGES * PAGE;
        }

        $step! {
            pub(super) fn address(index: usize, include_extra: bool) -> (out: Option<usize>)
            [ensures out == address_spec(index, include_extra),]
            {
                if index < BASE_PAGES {
                    return Some(BASE_START + index * PAGE);
                }
                let extra = index - BASE_PAGES;
                if include_extra && extra < EXTRA_PAGES {
                    return Some(EXTRA_START + extra * PAGE);
                }
                None
            }
        }

        $step! {
            #[cfg(feature = "server-root")]
            fn overlaps(start: usize, end: usize) -> (out: bool)
            [ensures out == !disjoint(start, end),]
            {
                start < end && start < EXTRA_END && EXTRA_START < end
            }
        }

        $step! {
            #[cfg(feature = "server-root")]
            pub(super) fn extra_available(
                dtb_start: usize, dtb_end: usize, initrd_start: usize, initrd_end: usize,
            ) -> (out: bool)
            [ensures out == (disjoint(dtb_start, dtb_end) && disjoint(initrd_start, initrd_end)),]
            {
                !overlaps(dtb_start, dtb_end) && !overlaps(initrd_start, initrd_end)
            }
        }
    };
}

macro_rules! cache_data {
    ($($item:tt)*) => { $($item)* };
}

macro_rules! cache_step {
    ($(#[$attr:meta])* $vis:vis fn $name:ident ($($args:tt)*) -> ($result:ident : $ret:ty)
        [$($contracts:tt)*] $body:block) => {
        $(#[$attr])* $vis fn $name($($args)*) -> $ret $body
    };
}

shared_cache_source!(cache_data, cache_step);
