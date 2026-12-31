//! Pure x86-64 PTE encoding for the 64 MiB bank. The hardware
//! adapter checks each observed word against the exact recorded effect.
use super::retirement::Perm;

macro_rules! user_leaf_source {
    ($data:ident, $step:ident) => {
        $data! {
            pub(super) const BASE: u64 = 0x0400_0000;
            pub(super) const PAGE_BYTES: u64 = 4096;
            pub(super) const FRAME_COUNT: usize = 16384;
            const USER: u64 = 0x65; // present, user, A/D preset
            const RW: u64 = 2;
            const NX: u64 = 0x8000_0000_0000_0000;
            const READ: u64 = USER + NX;
            const WRITE: u64 = USER + RW + NX;
            const EXEC: u64 = USER;
        }

        $step! {
            pub(super) fn address(frame: usize) -> (out: Option<u64>)
            [
                ensures out == if frame < 16384 {
                    Some((0x0400_0000 + frame as int * 4096) as u64)
                } else { None },
            ]
            {
                if frame >= FRAME_COUNT {
                    return None;
                }
                Some(BASE + frame as u64 * PAGE_BYTES)
            }
        }

        $step! {
            pub(super) fn encode(frame: usize, perm: Perm) -> (out: Option<u64>)
            [
                ensures out == if frame < 16384 {
                    Some(leaf_word(frame, perm) as u64)
                } else { None },
            ]
            {
                let pa = address(frame)?;
                // The address and attribute bits are disjoint. Perm::None
                // is an invalid hardware descriptor retaining the frame.
                let attributes = match perm {
                    Perm::None => 0,
                    Perm::Read => READ,
                    Perm::Write => WRITE,
                    Perm::Execute => EXEC,
                };
                Some(pa + attributes)
            }
        }

        $step! {
            pub(super) fn decode(word: u64) -> (out: Result<Option<(usize, Perm)>, ()>)
            [
                ensures out == classify(word),
            ]
            {
                if word == 0 {
                    return Ok(None);
                }
                // The bank is aligned to its size. Remove only the fourteen
                // frame bits. All remaining bits must match a complete tag.
                let frame = word / PAGE_BYTES % FRAME_COUNT as u64;
                let tag = word - frame * PAGE_BYTES;
                let perm = if tag == BASE {
                    Perm::None
                } else if tag == BASE + READ {
                    Perm::Read
                } else if tag == BASE + WRITE {
                    Perm::Write
                } else if tag == BASE + EXEC {
                    Perm::Execute
                } else {
                    return Err(());
                };
                Ok(Some((frame as usize, perm)))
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

user_leaf_source!(leaf_data, leaf_step);
