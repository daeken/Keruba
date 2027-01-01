//! Shared anonymous frames in the last 2 MiB of the low kernel reservation.
//! The linker and platform check the image bound before any user mappings.
macro_rules! anonymous_window_source {
    ($data:ident, $step:ident) => {
        $data! {
            pub(super) const PAGE: usize = 4096;
            pub(super) const START: usize = 0x43e0_0000;
            pub(super) const PAGES: usize = 512;
            pub(super) const END: usize = START + PAGES * PAGE;
        }
        $step! {
            pub(super) fn address(index: usize) -> (out: Option<usize>)
            [ensures out == address_spec(index),]
            {
                if index < PAGES {
                    Some(START + index * PAGE)
                } else {
                    None
                }
            }
        }
    };
}

macro_rules! data {
    ($($item:tt)*) => { $($item)* };
}

macro_rules! step {
    ($vis:vis fn $name:ident ($($args:tt)*) -> ($result:ident : $ret:ty)
        [$($contracts:tt)*] $body:block) => {
        $vis fn $name($($args)*) -> $ret $body
    };
}

anonymous_window_source!(data, step);
