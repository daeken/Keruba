//! Checked sector ranges shared by the block driver and the linked Verus proof.

macro_rules! block_range_source {
    ($item:ident) => {
        $item! { pub(super) const SECTOR_SIZE: usize = 512; }
        $item! { pub(super) const MAX_TRANSFER: usize = 4096; }
        $item! { pub(super) const SERVER_READ_TRANSFER: usize = 64 * 1024; }
        $item! { pub(super) const EINVAL: i32 = 22; }

        $item! {
            #[derive(Clone, Copy)]
            pub(super) struct TransferRange {
                next: u64,
                end: u64,
            }
        }

        $item! {
            pub(super) fn transfer_limit(server_read: bool) -> (limit: usize)
            [ensures limit == data_limit(server_read),]
            {
                if server_read { SERVER_READ_TRANSFER } else { MAX_TRANSFER }
            }
        }

        $item! {
            pub(super) fn valid_data_len(len: usize, server_read: bool) -> (valid: bool)
            [ensures valid == legal_data_len(len, server_read),]
            {
                len != 0 && len <= transfer_limit(server_read) && len % SECTOR_SIZE == 0
            }
        }

        $item! {
            pub(super) fn check_range(capacity: u64, sector: u64, len: usize)
                -> (result: Result<TransferRange, i32>)
            [ensures range_result(capacity, sector, len, result),]
            {
                if len % SECTOR_SIZE != 0 || sector > capacity {
                    return Err(EINVAL);
                }
                let sectors = (len / SECTOR_SIZE) as u64;
                if sectors > capacity - sector {
                    return Err(EINVAL);
                }
                Ok(TransferRange { next: sector, end: sector + sectors })
            }
        }

        $item! {
            pub(super) fn take_chunk(range: TransferRange, len: usize, server_read: bool)
                -> (result: Result<(u64, TransferRange), i32>)
            [ensures chunk_result(range, len, server_read, result),]
            {
                if !valid_data_len(len, server_read) {
                    return Err(EINVAL);
                }
                match check_range(range.end, range.next, len) {
                    Ok(chunk) => Ok((chunk.next, TransferRange { next: chunk.end, end: range.end })),
                    Err(error) => Err(error),
                }
            }
        }

        $item! {
            pub(super) fn checked_capacity(low: u32, high: u32, sector_size: usize)
                -> (result: Option<u64>)
            [ensures capacity_result(low, high, sector_size, result),]
            {
                let sectors = low as u64 + (high as u64) * 0x1_0000_0000;
                if sectors == 0 || sector_size != SECTOR_SIZE {
                    return None;
                }
                Some(sectors)
            }
        }
    };
}

macro_rules! plain_item {
    ($vis:vis fn $name:ident ($($args:tt)*) -> ($result:ident : $ret:ty)
        [$($contracts:tt)*] $body:block) => {
        $vis fn $name($($args)*) -> $ret $body
    };
    ($($item:tt)*) => { $($item)* };
}

block_range_source!(plain_item);
