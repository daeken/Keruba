//! Positions of live extents after rotating the packed cache tail.

macro_rules! cache_packing_source {
    ($function:ident) => {
        $function! {
            /// A nonempty packed target needs rotation when it has live data after it.
            pub(super) fn needs_rotation(target: usize, capacity: usize, used: usize) -> (result: bool)
            [ensures result == active(target as int, capacity as int, used as int),]
            {
                capacity != 0 && target < used && capacity < used - target
            }
        }

        $function! {
            /// Map the start of a nonempty packed extent across a tail rotation.
            /// The extent is the target or is disjoint from it.
            pub(super) fn rotated_start(start: usize, target: usize, capacity: usize, used: usize)
                -> (result: usize)
            [requires active(target as int, capacity as int, used as int),
                valid_start(start as int, target as int, capacity as int, used as int),
             ensures result as int == mapped_start(start as int, target as int,
                capacity as int, used as int), result < used,]
            {
                if start < target {
                    start
                } else if start == target {
                    used - capacity
                } else {
                    start - capacity
                }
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

cache_packing_source!(plain_function);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_and_final_extents_skip_rotation() {
        assert!(!needs_rotation(0, 0, 0));
        assert!(!needs_rotation(2, 0, 8));
        assert!(!needs_rotation(2, 6, 8));
        assert!(needs_rotation(2, 5, 8));
        assert!(!needs_rotation(usize::MAX, 1, usize::MAX));
        assert!(!needs_rotation(usize::MAX - 1, usize::MAX, usize::MAX));
    }

    #[test]
    fn extent_positions_match_the_rotated_bytes() {
        let original: [u8; 16] = core::array::from_fn(|index| index as u8);
        let mut bytes = original;
        let target = 3;
        let capacity = 4;
        let used = 13;
        assert!(needs_rotation(target, capacity, used));
        bytes[target..used].rotate_left(capacity);

        let mut covered = [false; 13];
        for (start, count) in [(0, 1), (1, 2), (target, capacity), (7, 1), (8, 5)] {
            let mapped = rotated_start(start, target, capacity, used);
            assert_eq!(
                bytes[mapped..mapped + count],
                original[start..start + count]
            );
            for covered_byte in &mut covered[mapped..mapped + count] {
                assert!(!*covered_byte);
                *covered_byte = true;
            }
        }
        assert!(covered.iter().all(|covered_byte| *covered_byte));
        assert_eq!(bytes[used..], original[used..]);
    }

    #[test]
    fn mapping_positions_near_the_integer_limit_does_not_overflow() {
        let used = usize::MAX;
        let target = used - 13;
        let capacity = 7;
        assert!(needs_rotation(target, capacity, used));
        assert_eq!(
            rotated_start(target - 1, target, capacity, used),
            target - 1
        );
        assert_eq!(rotated_start(target, target, capacity, used), used - 7);
        assert_eq!(rotated_start(target + 7, target, capacity, used), target);
        assert_eq!(rotated_start(used - 1, target, capacity, used), used - 8);
    }
}
