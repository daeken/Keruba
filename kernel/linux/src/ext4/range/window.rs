//! The byte windows used when applying an ext4 edit to one logical page.
use core::ops::Range;

macro_rules! ext4_window_source {
    ($item:ident) => {
        $item! { const PAGE_BYTES: u64 = 4096; }

        $item! {
            pub(super) struct CopyWindow {
                pub(super) destination: Range<usize>,
                pub(super) source: Range<usize>,
            }
        }

        $item! {
            /// Admit a byte edit up to the volume limit. An empty edit only truncates.
            pub(super) fn edit_bytes(offset: u64, len: usize, limit: u64)
                -> (result: Option<Range<u64>>)
            [ensures edit_result(offset, len, limit, result),]
            {
                let len = len as u64;
                if len == 0 {
                    return Some(0..0);
                }
                if offset > limit || len > limit - offset {
                    return None;
                }
                Some(offset..offset + len)
            }
        }

        $item! {
            fn page_start(logical: u32) -> (result: u64)
            [ensures result as int == page_base(logical), result <= u64::MAX - PAGE_BYTES,]
            {
                logical as u64 * PAGE_BYTES
            }
        }

        $item! {
            /// Select the initialized bytes before the earlier EOF.
            pub(super) fn preserved_prefix(logical: u32, prefix: u64, initialized: bool)
                -> (result: usize)
            [ensures result <= 4096,
                forall |index: int| 0 <= index < 4096 ==> (index < result as int)
                    == #[trigger] preserve_byte(logical, prefix, initialized, index),]
            {
                let page = page_start(logical);
                if !initialized || prefix <= page {
                    return 0;
                }
                let len = prefix - page;
                if len < PAGE_BYTES {
                    len as usize
                } else {
                    PAGE_BYTES as usize
                }
            }
        }

        $item! {
            /// Intersect a logical page with the admitted edit and translate both slices.
            pub(super) fn overlap(logical: u32, bytes: &Range<u64>)
                -> (result: Option<CopyWindow>)
            [requires bytes.start <= bytes.end,
                bytes.end as int - bytes.start as int <= usize::MAX as int,
             ensures window_result(logical, bytes, result),]
            {
                let page = page_start(logical);
                let page_end = page + PAGE_BYTES;
                let start = if page < bytes.start { bytes.start } else { page };
                let end = if bytes.end < page_end { bytes.end } else { page_end };
                if start >= end {
                    return None;
                }
                Some(CopyWindow {
                    destination: (start - page) as usize..(end - page) as usize,
                    source: (start - bytes.start) as usize..(end - bytes.start) as usize,
                })
            }
        }
    };
}

macro_rules! plain_item {
    ($(#[$attr:meta])* $vis:vis fn $name:ident ($($args:tt)*) -> ($result:ident : $ret:ty)
        [$($contract:tt)*] $body:block) => {
        $(#[$attr])*
        $vis fn $name($($args)*) -> $ret $body
    };
    ($($item:tt)*) => { $($item)* };
}

ext4_window_source!(plain_item);

const _: () = assert!(PAGE_BYTES == super::BLOCK_BYTES);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn edit_admission_handles_empty_exact_limit_and_overflow() {
        assert_eq!(edit_bytes(u64::MAX, 0, 1), Some(0..0));
        assert_eq!(
            edit_bytes(u64::MAX - 1, 1, u64::MAX),
            Some(u64::MAX - 1..u64::MAX)
        );
        assert_eq!(edit_bytes(u64::MAX - 1, 2, u64::MAX), None);
        assert_eq!(edit_bytes(u64::MAX, 1, PAGE_BYTES), None);
        assert_eq!(edit_bytes(3, 3, 5), None);
    }

    #[test]
    fn clips_a_cross_page_edit_in_both_coordinate_spaces() {
        let edit = 4094..4099;
        let first = overlap(0, &edit).unwrap();
        assert_eq!(first.destination, 4094..4096);
        assert_eq!(first.source, 0..2);
        let second = overlap(1, &edit).unwrap();
        assert_eq!(second.destination, 0..3);
        assert_eq!(second.source, 2..5);

        let edit = 10..20_000;
        let whole = overlap(3, &edit).unwrap();
        assert_eq!(whole.destination, 0..4096);
        assert_eq!(whole.source, 12_278..16_374);
    }

    #[test]
    fn disjoint_and_zero_length_edits_return_no_slices() {
        assert!(overlap(1, &(0..4096)).is_none());
        assert!(overlap(1, &(8192..8200)).is_none());
        assert!(overlap(1, &(4098..4098)).is_none());
        let last_page = u32::MAX;
        let end = (u64::from(last_page) + 1) * 4096;
        let last = overlap(last_page, &(end - 1..end)).unwrap();
        assert_eq!(last.destination, 4095..4096);
        assert_eq!(last.source, 0..1);
    }

    #[test]
    fn earlier_eof_and_uninitialized_pages_bound_the_preserved_prefix() {
        assert_eq!(preserved_prefix(1, 4095, true), 0);
        assert_eq!(preserved_prefix(1, 4096, true), 0);
        assert_eq!(preserved_prefix(1, 4101, true), 5);
        assert_eq!(preserved_prefix(1, 8192, true), 4096);
        assert_eq!(preserved_prefix(1, u64::MAX, true), 4096);
        assert_eq!(preserved_prefix(1, 4101, false), 0);
    }
}
