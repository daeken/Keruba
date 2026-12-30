// Shared ext4 directory record arithmetic. All offsets are relative to
// one 4096-byte block. The final 12 bytes can hold a checksum tail.
macro_rules! record_source {
    ($step:ident) => {
        $step! {
            pub(super) fn advance(at: usize, len: usize, count: usize, limit: usize)
                -> (result: Option<usize>)
            [
                ensures
                    result == if legal(at, len, count, limit) {
                        Some((at as int + len as int) as usize)
                    } else { None },
                    match result {
                        Some(next) => {
                            &&& at < next <= limit <= 4096
                            &&& next % 4 == 0
                            &&& at as int + 8 + count as int <= next as int
                        },
                        None => true,
                    },
            ]
            {
                if (limit != 4096 && limit != 4084) || at > limit || at % 4 != 0
                    || count > 255 || len < 8 + count || len % 4 != 0 || len > limit - at
                {
                    return None;
                }
                Some(at + len)
            }
        }

        $step! {
            pub(super) fn place(at: usize, count: usize, limit: usize)
                -> (result: Option<(usize, usize)>)
            [
                ensures
                    result.is_some() == encodable(at, count, limit),
                    match result {
                        Some((start, next)) => {
                            &&& start == if at as int + width(count) <= limit as int { at } else { 0 }
                            &&& next as int == start as int + width(count)
                            &&& next <= limit <= 4096
                            &&& 8 + count as int <= (next as int - start as int) < 12 + count as int
                            &&& legal(start, (next - start) as usize, count, limit)
                            &&& legal(start, (limit - start) as usize, count, limit)
                        },
                        None => true,
                    },
            ]
            {
                if (limit != 4096 && limit != 4084) || at > limit || at % 4 != 0
                    || count == 0 || count > 255
                {
                    return None;
                }
                let need = ((count + 11) / 4) * 4;
                let start = if at + need <= limit { at } else { 0 };
                Some((start, start + need))
            }
        }
    }
}

macro_rules! production_step {
    ($vis:vis fn $name:ident ($($args:tt)*) -> ($result:ident : $ret:ty)
        [$($contracts:tt)*] $body:block) => {
        #[allow(clippy::manual_is_multiple_of, reason = "Verus checks these integer expressions")]
        $vis fn $name($($args)*) -> $ret $body
    };
}

record_source!(production_step);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn packed_and_final_forms_have_the_correct_next_offset() {
        for limit in [4084, 4096] {
            for at in (0..=limit).step_by(4) {
                for n in 1..=255 {
                    let (start, end) = place(at, n, limit).unwrap();
                    let width = (8 + n).next_multiple_of(4);
                    assert_eq!(start, if at + width > limit { 0 } else { at });
                    assert_eq!(end, start + width);
                    assert_eq!(advance(start, width, n, limit), Some(end));
                    assert_eq!(advance(start, limit - start, n, limit), Some(limit));
                }
            }
        }
    }

    #[test]
    fn invalid_sizes_and_alignment_are_refused() {
        for n in [0, 256, usize::MAX] {
            assert_eq!(place(0, n, 4096), None);
        }
        for at in [1, 4085, 4096, usize::MAX] {
            assert_eq!(advance(at, 12, 1, 4084), None);
        }
        for len in [0, 4, 8, 10, 11, 14, 4088, 4096, usize::MAX] {
            assert_eq!(advance(0, len, 1, 4084), None);
        }
        assert_eq!(advance(0, 12, usize::MAX, 4096), None);
        assert_eq!(place(0, 1, usize::MAX), None);
        assert_eq!(advance(0, 12, 1, usize::MAX), None);
    }
}
