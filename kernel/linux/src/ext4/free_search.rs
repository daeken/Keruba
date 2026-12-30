//! Circular free-block search for the ext4 allocation bitmap.

macro_rules! free_search_source {
    ($function:ident, $scan:ident, $facts:ident) => {
        $scan! {
            fn first_clear(bits: &[u8], start: u32, end: u32) -> (result: Option<u32>)
            [requires start <= end, end as int <= bits@.len() * 8,
             ensures scan_result(bits@, start, end, result),]
            { let mut block = start; }
            while [block < end]
            [invariant start <= block <= end, end as int <= bits@.len() * 8,
                occupied_range(bits@, start, block),
             decreases end - block,]
            {
                let byte = (block / 8) as usize;
                if bits[byte] & (1u8 << (block % 8)) == 0 {
                    return Some(block);
                }
                $facts! { extend_occupied(bits@, start, block); }
                block += 1;
            }
            { None }
        }

        $function! {
            /// Claim the first clear block starting at the cursor, wrapping past block 1.
            /// The mounted geometry establishes `2 <= *next <= blocks <= bits.len() * 8`.
            pub(super) fn claim(bits: &mut [u8], blocks: u32, next: &mut u32)
                -> (result: Option<u32>)
            [requires 2 <= *old(next) <= blocks, blocks as int <= old(bits)@.len() * 8,
             ensures claim_result(old(bits)@, final(bits)@, blocks, *old(next), *final(next), result),]
            {
                let start = *next;
                let block = match first_clear(bits, start, blocks) {
                    Some(block) => block,
                    None => match first_clear(bits, 2, start) {
                        Some(block) => block,
                        None => {
                            $facts! { join_occupied(bits@, 2, start, blocks); }
                            return None;
                        }
                    },
                };
                $facts! { assert(first_in_order(bits@, blocks, start, block)); }
                let byte = (block / 8) as usize;
                bits[byte] |= 1u8 << (block % 8);
                $facts! { mark_only(old(bits)@, bits@, block); }
                *next = block + 1;
                Some(block)
            }
        }
    };
}

macro_rules! plain_function {
    ($(#[$attr:meta])* $vis:vis fn $name:ident ($($args:tt)*) -> ($result:ident : $ret:ty)
        [$($contract:tt)*] $body:block) => {
        $(#[$attr])*
        $vis fn $name($($args)*) -> $ret $body
    };
}

macro_rules! plain_scan {
    ($vis:vis fn $name:ident ($($args:tt)*) -> ($result:ident : $ret:ty) [$($contract:tt)*]
        { $($start:tt)* } while [$($condition:tt)*] [$($invariants:tt)*] $body:block
        { $($end:tt)* }) => {
        $vis fn $name($($args)*) -> $ret {
            $($start)*
            while $($condition)* $body
            $($end)*
        }
    };
}

macro_rules! no_facts {
    ($($facts:tt)*) => {};
}

free_search_source!(plain_function, plain_scan, no_facts);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scans_forward_then_wraps_without_claiming_reserved_blocks() {
        let mut bits = [0b1110_1010, 0b1111_1110];
        let mut next = 5;
        assert_eq!(claim(&mut bits, 16, &mut next), Some(8));
        assert_eq!(next, 9);
        assert_eq!(bits, [0b1110_1010, 0b1111_1111]);
        assert_eq!(claim(&mut bits, 16, &mut next), Some(2));
        assert_eq!(next, 3);
        assert_eq!(claim(&mut bits, 16, &mut next), Some(4));
        assert_eq!(next, 5);
        assert_eq!(claim(&mut bits, 16, &mut next), None);
        assert_eq!(next, 5);
        assert_eq!(bits, [0b1111_1110, 0b1111_1111]);
    }

    #[test]
    fn exhaustion_ignores_clear_bits_after_the_last_physical_block() {
        let mut bits = [0b1111_1100, 0b0010_0101];
        let mut next = 9;
        let before = bits;
        assert_eq!(claim(&mut bits, 9, &mut next), None);
        assert_eq!(next, 9);
        assert_eq!(bits, before);
        assert_eq!(claim(&mut bits, 10, &mut next), Some(9));
        assert_eq!(next, 10);
        assert_eq!(bits, [before[0], before[1] | 2]);
    }

    #[test]
    fn allocation_stops_at_the_full_bitmap_capacity() {
        let mut bits = [0xff; 16_384];
        let blocks = 131_072;
        bits[16_383] = 0x7f;
        let mut next = blocks;
        assert_eq!(claim(&mut bits, blocks, &mut next), Some(blocks - 1));
        assert_eq!(next, blocks);
        assert_eq!(bits[16_383], 0xff);
        assert_eq!(claim(&mut bits, blocks, &mut next), None);
        assert_eq!(next, blocks);
    }
}
