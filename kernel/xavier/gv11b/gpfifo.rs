//! Ordinary low-address Volta GPFIFO fetch descriptor arithmetic.

macro_rules! gv11b_gpfifo_source {
    ($item:ident) => {
        $item! {
            pub(super) const GPFIFO_MAX_WORDS: usize = 0x1f_ffff;
        }

        $item! {
            pub(super) fn entry_words(push_va: u32, word_count: usize)
                -> (result: Option<[u32; 2]>)
            [ensures entry_valid(push_va, word_count, result),]
            {
                if push_va % 4 != 0 || word_count == 0 || word_count > GPFIFO_MAX_WORDS {
                    return None;
                }
                let push_end = push_va as u64 + word_count as u64 * 4;
                if push_end > 0x1_0000_0000 {
                    return None;
                }
                Some([push_va, word_count as u32 * 1024])
            }
        }
    };
}

macro_rules! item {
    ($vis:vis fn $name:ident ($($args:tt)*) -> ($result:ident : $ret:ty)
        [$($contract:tt)*] $body:block) => {
        $vis fn $name($($args)*) -> $ret $body
    };
    ($($item:tt)*) => { $($item)* };
}

gv11b_gpfifo_source!(item);
