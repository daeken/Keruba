//! Guarded NVMe root arithmetic shared with the linked Verus proof.
use super::EIO;

macro_rules! xavier_root_window_source {
    ($data:ident, $step:ident) => {
        $data! {
            pub(super) const SECTORS: u64 = 8;

            #[derive(Debug, PartialEq, Eq)]
            pub(super) struct Window {
                pub(super) data: u64,
                pub(super) blocks: u32,
            }
        }

        $step! {
            pub(super) fn within(head: u64, blocks: u32, first: u64, last: u64, total: u64)
                -> (result: Option<Self>)
            [ensures admitted(head, blocks, first, last, total, result),]
            {
                if blocks == 0 || first == 0 || head <= first || head % SECTORS != 0 || last >= total {
                    return None;
                }
                // Include the complete head and tail pages in the capacity test.
                let Some(end) = head.checked_add((blocks as u64 + 2) * SECTORS) else {
                    return None;
                };
                if end > last + 1 {
                    return None;
                }
                Some(Self {
                    data: head + SECTORS,
                    blocks,
                })
            }
        }

        $step! {
            pub(super) fn tail(&self) -> (result: u64)
            [requires valid(self), ensures result as int == data_end(self),]
            {
                self.data + self.blocks as u64 * SECTORS
            }
        }

        $step! {
            pub(super) fn lba(&self, block: u32) -> (result: Result<u64, i32>)
            [requires valid(self), ensures translated(self, block, result),]
            {
                if block >= self.blocks {
                    return Err(EIO);
                }
                Ok(self.data + block as u64 * SECTORS)
            }
        }
    };
}

macro_rules! data {
    ($($item:tt)*) => { $($item)* };
}

macro_rules! step {
    ($vis:vis fn $name:ident ($($args:tt)*) -> ($result:ident : $ret:ty)
        [$($contract:tt)*] $body:block) => {
        impl Window {
            $vis fn $name($($args)*) -> $ret $body
        }
    };
}

xavier_root_window_source!(data, step);
