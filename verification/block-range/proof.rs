//! The exact range and cursor operations linked into the VirtIO block driver.
#![no_std]
#![allow(dead_code)]

#[macro_use]
#[path = "../../kernel/linux/src/virtio_block_range.rs"]
mod production;

mod checked {
    use vstd::prelude::*;

    macro_rules! checked_item {
        ($vis:vis const fn $name:ident ($($args:tt)*) -> ($result:ident : $ret:ty)
            [$($contracts:tt)*] $body:block) => {
            checked_item! { $vis fn $name($($args)*) -> ($result : $ret) [$($contracts)*] $body }
        };
        ($vis:vis fn $name:ident ($($args:tt)*) -> ($result:ident : $ret:ty)
            [$($contracts:tt)*] $body:block) => {
            verus! {
                fn $name($($args)*) -> ($result: $ret)
                    $($contracts)*
                    $body
            }
        };
        ($($item:tt)*) => { verus! { $($item)* } };
    }
    block_range_source!(checked_item);

    verus! {
    spec fn data_limit(server_root: bool) -> int {
        if server_root { 65536 } else { 4096 }
    }

    spec fn legal_data_len(len: usize, server_root: bool) -> bool {
        512 <= len <= data_limit(server_root) && len as int % 512 == 0
    }

    spec fn sector_end(sector: u64, len: usize) -> int {
        sector as int + len as int / 512
    }

    spec fn fits(capacity: u64, sector: u64, len: usize) -> bool {
        len as int % 512 == 0 && sector_end(sector, len) <= capacity as int
    }

    spec fn range_result(capacity: u64, sector: u64, len: usize,
                         result: Result<TransferRange, i32>) -> bool {
        match result {
            Ok(range) => {
                &&& fits(capacity, sector, len)
                &&& range.next == sector
                &&& range.end as int == sector_end(sector, len)
            },
            Err(code) => code == 22 && !fits(capacity, sector, len),
        }
    }

    spec fn chunk_result(range: TransferRange, len: usize, server_root: bool,
                         result: Result<(u64, TransferRange), i32>) -> bool {
        let fits_chunk = legal_data_len(len, server_root) && fits(range.end, range.next, len);
        match result {
            Ok((first, rest)) => {
                &&& fits_chunk
                &&& first == range.next
                &&& rest.next as int == sector_end(range.next, len)
                &&& first < rest.next <= range.end
                &&& rest.end == range.end
            },
            Err(code) => code == 22 && !fits_chunk,
        }
    }

    spec fn math_capacity(low: u32, high: u32) -> int {
        low as int + high as int * 4294967296
    }

    spec fn capacity_result(low: u32, high: u32, sector_size: usize, result: Option<u64>) -> bool {
        let expected = math_capacity(low, high);
        match result {
            Some(sectors) => 0 < expected && sectors as int == expected && sector_size == 512,
            None => expected == 0 || sector_size != 512,
        }
    }

    // The driver chunks slices at the corresponding transfer limit.
    // The next chunk always fits the checked range and advances it by exactly
    // the number of sectors removed from the remaining slice.
    fn accepts_next_slice_chunk(range: TransferRange, remaining: usize, server_root: bool)
        -> (result: Result<(u64, TransferRange), i32>)
        requires
            0 < remaining,
            remaining as int % 512 == 0,
            range.next as int + remaining as int / 512 == range.end as int,
        ensures
            match result {
                Ok((sector, rest)) => {
                    let limit = data_limit(server_root);
                    let len = if remaining <= limit { remaining as int } else { limit };
                    &&& sector == range.next
                    &&& legal_data_len(len as usize, server_root)
                    &&& range.next < rest.next <= range.end
                    &&& rest.next as int + (remaining as int - len) / 512 == range.end as int
                    &&& (remaining as int - len) % 512 == 0
                    &&& rest.end == range.end
                },
                Err(_) => false,
            },
    {
        let limit = transfer_limit(server_root);
        let len = if remaining <= limit { remaining } else { limit };
        take_chunk(range, len, server_root)
    }
    }
}
