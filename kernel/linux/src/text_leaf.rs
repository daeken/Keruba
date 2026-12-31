//! Arm user L3 descriptor encoding for immutable text snapshots.
use super::Perm;

macro_rules! text_leaf_source {
    ($data:ident, $step:ident) => {
        $data! {
            pub(super) const START: u64 = 0x5f00_0000;
            pub(super) const FRAMES: usize = 4095;
            const PAGE_BYTES: u64 = 4096;
            const USER: u64 = 0x0020_0000_0000_0f43; // access, user page, PXN
            const RO: u64 = 0x80;
            const UXN: u64 = 0x0040_0000_0000_0000;
            const READ: u64 = USER + RO + UXN;
            const EXEC: u64 = USER + RO;
        }

        $step! {
            pub(super) fn encode(index: usize, perm: Perm) -> (out: Option<u64>)
            [ensures out == encode_spec(index, perm),]
            {
                if index >= FRAMES {
                    return None;
                }
                let attributes = match perm {
                    Perm::None => 0,
                    Perm::Read => READ,
                    Perm::Write => return None,
                    Perm::Execute => EXEC,
                };
                Some(START + index as u64 * PAGE_BYTES + attributes)
            }
        }
    };
}

macro_rules! leaf_data {
    ($($item:tt)*) => { $($item)* };
}

macro_rules! leaf_step {
    ($vis:vis fn $name:ident ($($args:tt)*) -> ($result:ident : $ret:ty)
        [$($contracts:tt)*] $body:block) => {
        $vis fn $name($($args)*) -> $ret $body
    };
}

text_leaf_source!(leaf_data, leaf_step);
