//! Complete 4 KiB NVMe requests within an accepted, guarded ext4 extent.
#![no_std]
#![allow(dead_code)]

#[macro_use]
#[path = "../../kernel/linux/src/xavier/root_window.rs"]
mod production;

use vstd::prelude::*;

verus! {
const EIO: i32 = 5;
}

mod checked {
    use super::EIO;
    use vstd::prelude::*;

    macro_rules! checked_data {
        ($($item:tt)*) => { verus! { $($item)* } };
    }

    macro_rules! checked_step {
        ($vis:vis fn $name:ident ($($args:tt)*) -> ($result:ident : $ret:ty)
            [$($contract:tt)*] $body:block) => {
            verus! {
                impl Window {
                    fn $name($($args)*) -> ($result: $ret) $($contract)* $body
                }
            }
        };
    }

    xavier_root_window_source!(checked_data, checked_step);

    verus! {

    spec fn fits(head: u64, blocks: u32, first: u64, last: u64, total: u64) -> bool {
        &&& blocks > 0
        &&& 0 < first < head
        &&& head as int % 8 == 0
        &&& last < total
        &&& head as int + (blocks as int + 2) * 8 <= last as int + 1
    }

    spec fn data_end(window: &Window) -> int {
        window.data as int + window.blocks as int * 8
    }

    spec fn valid(window: &Window) -> bool {
        &&& window.blocks > 0
        &&& window.data >= 8
        &&& window.data as int % 8 == 0
        &&& data_end(window) + 8 <= u64::MAX as int
    }

    spec fn admitted(head: u64, blocks: u32, first: u64, last: u64, total: u64,
                    result: Option<Window>) -> bool {
        match result {
            Some(window) => {
                &&& fits(head, blocks, first, last, total)
                &&& valid(&window)
                &&& window.data as int == head as int + 8
                &&& window.blocks == blocks
                &&& data_end(&window) + 8 <= last as int + 1
            },
            None => !fits(head, blocks, first, last, total),
        }
    }

    spec fn translated(window: &Window, block: u32, result: Result<u64, i32>) -> bool {
        match result {
            Ok(lba) => {
                &&& block < window.blocks
                &&& lba as int == window.data as int + block as int * 8
                &&& window.data <= lba
                &&& lba as int + 8 <= data_end(window)
            },
            Err(errno) => block >= window.blocks && errno == 5,
        }
    }

    // Inclusive GPT end, exclusive namespace end, and both full guard pages.
    fn complete_request(head: u64, blocks: u32, first: u64, last: u64, total: u64, block: u32)
        -> (result: Option<(u64, u64)>)
        ensures
            match result {
                Some((lba, tail)) => {
                    &&& block < blocks
                    &&& lba as int == head as int + (block as int + 1) * 8
                    &&& tail as int == head as int + (blocks as int + 1) * 8
                    &&& first < head
                    &&& head as int + 8 <= lba as int
                    &&& lba as int + 8 <= tail as int
                    &&& tail as int + 8 <= last as int + 1 <= total as int
                },
                None => !fits(head, blocks, first, last, total) || block >= blocks,
            },
    {
        let Some(window) = Window::within(head, blocks, first, last, total) else {
            return None;
        };
        match window.lba(block) {
            Ok(lba) => Some((lba, window.tail())),
            Err(_) => None,
        }
    }

    } // verus!
}
