//! Read-only or executable snapshots on q35. Firmware owns the top
//! of RAM. Back the last 2 MiB window with the former DTB window,
//! which is unused by a disk-only PVH boot.
use super::{Perm, user_leaf};

macro_rules! x86_text_leaf_source {
    ($data:ident, $step:ident) => {
        $data! {
            pub(super) const FRAMES: usize = 4095;
            const FOLD: usize = 3584;
            const START: u64 = 0x1f00_0000;
            const LOW: u64 = 0x0800_0000;
        }

        $step! {
            pub(super) fn encode(index: usize, perm: Perm) -> (out: Option<u64>)
            [ensures out == text_word(index, perm),]
            {
                if index >= FRAMES || matches!(perm, Perm::Write) {
                    return None;
                }
                let (base, offset) = if index < FOLD {
                    (START, index)
                } else {
                    (LOW, index - FOLD)
                };
                Some(user_leaf::encode(offset, perm)? + (base - user_leaf::BASE))
            }
        }
    };
}

macro_rules! native_data {
    ($($item:tt)*) => { $($item)* };
}
macro_rules! native_step {
    ($vis:vis fn $name:ident ($($args:tt)*) -> ($out:ident : $ret:ty)
        [$($contracts:tt)*] $body:block) => {
        $vis fn $name($($args)*) -> $ret $body
    };
}

x86_text_leaf_source!(native_data, native_step);

#[cfg(test)]
mod tests {
    use super::*;
    use keruba_linux::layout::{PAGE, SHARED_EXTRA, TEXT, WRITEBACK};

    #[test]
    fn snapshots_avoid_cache_and_firmware_and_refuse_write() {
        let offset = 0x4000_0000;
        let pages = (WRITEBACK.end - offset..510 << 20)
            .chain(128 << 20..SHARED_EXTRA.start - offset - PAGE)
            .step_by(PAGE);
        assert_eq!(FRAMES, TEXT.len() / PAGE);
        let mut checked = 0;
        for (i, pa) in pages.enumerate() {
            assert_eq!(encode(i, Perm::None), Some(pa as u64));
            assert_eq!(encode(i, Perm::Execute), Some(pa as u64 | 0x65));
            assert_eq!(encode(i, Perm::Read), Some(pa as u64 | 0x65 | 1 << 63));
            assert_eq!(encode(i, Perm::Write), None);
            checked += 1;
        }
        assert_eq!(checked, FRAMES);
        assert_eq!(encode(checked, Perm::Read), None);
        assert_eq!(encode(usize::MAX, Perm::Execute), None);
    }
}
