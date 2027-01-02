//! Preview slot and copy interval arithmetic shared with the linked proof.
macro_rules! hd60_window_source {
    ($data:ident, $step:ident) => {
        $data! {
            pub const SLOTS: usize = 4;
            pub const SLOT_BYTES: usize = 0x466000;
            const SLOT_WORDS: usize = SLOT_BYTES / 8;
            pub(super) const AUDIO_CHUNK: usize = 8192;
            pub(super) const CHANNELS: usize = 8;
            pub(super) const VIDEO_BYTES: usize = SLOT_BYTES * SLOTS;
            pub const DMA_BYTES: usize = VIDEO_BYTES + AUDIO_CHUNK * SLOTS * CHANNELS;
            pub(super) const HD_BYTES: usize = 1280 * 720 * 3 / 2;
            pub(super) const FULL_HD_BYTES: usize = 1920 * 1080 * 3 / 2;
            const COPY_WINDOW_NS: u64 = 40_000_000;
        }

        $step! {
            pub fn slot(index: usize, bytes: usize) -> (result: Option<(usize, usize)>)
            [ensures slot_valid(index, bytes, result),]
            {
                if index >= SLOTS || (bytes != HD_BYTES && bytes != FULL_HD_BYTES) {
                    return None;
                }
                Some((index * SLOT_WORDS, bytes / 8))
            }
        }

        $step! {
            pub fn elapsed(previous: u64, current: u64, end: u64) -> (result: Option<u64>)
            [ensures interval_valid(previous, current, end, result),]
            {
                if current < previous || end < current {
                    return None;
                }
                let elapsed = end - previous;
                if elapsed >= COPY_WINDOW_NS {
                    return None;
                }
                Some(elapsed)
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
        $vis fn $name($($args)*) -> $ret $body
    };
}

hd60_window_source!(data, step);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slot_offsets_and_lengths_keep_video_before_audio() {
        for index in 0..SLOTS {
            for bytes in [HD_BYTES, FULL_HD_BYTES] {
                let (offset, count) = slot(index, bytes).unwrap();
                assert_eq!(offset * 8, index * SLOT_BYTES);
                assert_eq!(count * 8, bytes);
                assert!((offset + count) * 8 <= (index + 1) * SLOT_BYTES);
                assert!((offset + count) * 8 <= VIDEO_BYTES);
                if index + 1 < SLOTS {
                    for next in [HD_BYTES, FULL_HD_BYTES] {
                        assert!(offset + count <= slot(index + 1, next).unwrap().0);
                    }
                }
            }
        }
        assert_eq!(DMA_BYTES - VIDEO_BYTES, SLOTS * CHANNELS * AUDIO_CHUNK);
        for index in [SLOTS, usize::MAX] {
            assert_eq!(slot(index, HD_BYTES), None);
            assert_eq!(slot(index, FULL_HD_BYTES), None);
        }
        for bytes in [0, HD_BYTES - 1, FULL_HD_BYTES + 8, SLOT_BYTES, usize::MAX] {
            assert_eq!(slot(0, bytes), None);
            assert_eq!(slot(SLOTS - 1, bytes), None);
        }
    }

    #[test]
    fn elapsed_rejects_strict_bound_and_backward_ticks() {
        let limit = COPY_WINDOW_NS;
        assert_eq!(elapsed(0, 0, 0), Some(0));
        assert_eq!(elapsed(10, 11, 10 + limit - 1), Some(limit - 1));
        assert_eq!(
            elapsed(u64::MAX - limit + 1, u64::MAX, u64::MAX),
            Some(limit - 1)
        );
        assert_eq!(elapsed(10, 11, 10 + limit), None);
        assert_eq!(elapsed(10, 10 + limit, 10 + limit), None);
        assert_eq!(elapsed(10, 11, 10 + limit + 1), None);
        assert_eq!(elapsed(10, 9, 11), None);
        assert_eq!(elapsed(10, 12, 11), None);
        assert_eq!(elapsed(u64::MAX, 0, 1), None);
        assert_eq!(elapsed(u64::MAX - 1, u64::MAX, 0), None);
    }
}
