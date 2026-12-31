//! Address selection and edits for untouched anonymous reservations.

macro_rules! sparse_bitmap_source {
    ($data:ident, $step:ident, $facts:ident) => {
        $data! {
            pub(super) const PAGE_BYTES: usize = 4096;
        }

        $step! {
            fn bit [const START: usize](va: usize) -> (out: (usize, u64))
            [
                requires va >= START,
                ensures
                    out.0 as int == page(va, START) / 64,
                    out.1 == 1u64 << (page(va, START) % 64) as u32,
            ]
            {
                let index = (va - START) / PAGE_BYTES;
                (index / 64, 1u64 << (index % 64) as u32)
            }
        }

        $step! {
            pub(super) fn contains [const WORDS: usize, const START: usize, const END: usize](
                bitmap: &[u64; WORDS], va: usize,
            ) -> (out: bool)
            [
                requires arena(WORDS, START, END),
                ensures out == (in_arena(va, START, END) && occupied(bitmap@, page(va, START))),
            ]
            {
                if va < START || va >= END {
                    return false;
                }
                let (word, mask) = bit::<START>(va);
                $facts! { address_in_bounds(va, WORDS, START, END); }
                let value = bitmap[word];
                $facts! { masked_read(value, (page(va, START) % 64) as u32); }
                value & mask != 0
            }
        }

        $step! {
            pub(super) fn insert [const WORDS: usize, const START: usize, const END: usize](
                bitmap: &mut [u64; WORDS], va: usize,
            ) -> (out: ())
            [
                requires
                    arena(WORDS, START, END),
                    in_arena(va, START, END),
                    !occupied(old(bitmap)@, page(va, START)),
                ensures edited(old(bitmap)@, final(bitmap)@, page(va, START), true),
            ]
            {
                $facts!(remember before, bitmap);
                let (word, mask) = bit::<START>(va);
                $facts! { address_in_bounds(va, WORDS, START, END); }
                let value = bitmap[word];
                $facts! { masked_read(value, (page(va, START) % 64) as u32); }
                assert!(value & mask == 0);
                bitmap[word] = value | mask;
                $facts! { isolated_edit(before@, bitmap@, page(va, START), true); }
            }
        }

        $step! {
            pub(super) fn remove [const WORDS: usize, const START: usize, const END: usize](
                bitmap: &mut [u64; WORDS], va: usize,
            ) -> (out: bool)
            [
                requires arena(WORDS, START, END),
                ensures
                    !in_arena(va, START, END) ==> !out && final(bitmap)@ == old(bitmap)@,
                    in_arena(va, START, END) ==> {
                        &&& out == occupied(old(bitmap)@, page(va, START))
                        &&& edited(old(bitmap)@, final(bitmap)@, page(va, START), false)
                    },
            ]
            {
                if va < START || va >= END {
                    return false;
                }
                $facts!(remember before, bitmap);
                let (word, mask) = bit::<START>(va);
                $facts! { address_in_bounds(va, WORDS, START, END); }
                let value = bitmap[word];
                let occupied = value & mask != 0;
                bitmap[word] = value & !mask;
                $facts! {
                    masked_read(value, (page(va, START) % 64) as u32);
                    isolated_edit(before@, bitmap@, page(va, START), false);
                }
                occupied
            }
        }
    };
}

macro_rules! runtime_data {
    ($item:item) => {
        $item
    };
}

macro_rules! runtime_step {
    ($vis:vis fn $name:ident [$($params:tt)*]($($args:tt)*) -> ($out:ident : $ret:ty)
        [$($contract:tt)*] $body:block) => {
        $vis fn $name<$($params)*>($($args)*) -> $ret $body
    };
}

macro_rules! runtime_facts {
    ($($fact:tt)*) => {};
}

sparse_bitmap_source!(runtime_data, runtime_step, runtime_facts);
