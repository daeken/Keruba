//! Numeric rules for 32-bit host1x timelines. Lease and sample validity are
//! checked by callers. The ordinary and verified expansions share bodies.

macro_rules! syncpoint_math_source {
    ($step:ident) => {
        $step! {
            pub fn expired(threshold: u32, current: u32, issued: Option<u32>) -> (out: bool)
            [
                ensures out == deadline_expired(threshold, current, issued),
            ]
            {
                let distance = current.wrapping_sub(threshold);
                match issued {
                    Some(max) => max.wrapping_sub(threshold) >= distance,
                    None => distance < 0x8000_0000,
                }
            }
        }

        $step! {
            pub fn advance_submit(before: u32, live: u32) -> (out: Option<u32>)
            [
                ensures
                    out.is_some() == one_step(before, live),
                    out.is_some() ==> out == Some(live),
            ]
            {
                if live == before.wrapping_add(1) {
                    Some(live)
                } else {
                    None
                }
            }
        }
    };
}

macro_rules! runnable {
    ($vis:vis fn $name:ident ($($args:tt)*) -> ($out:ident : $ret:ty)
        [$($contract:tt)*] $body:block) => {
        $vis fn $name($($args)*) -> $ret $body
    };
}

syncpoint_math_source!(runnable);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn expiry_matches_circular_intervals_at_boundaries() {
        const MODULUS: u64 = 1 << 32;
        const HALF: u64 = 1 << 31;
        const BOUNDARY: [u32; 9] = [
            0,
            1,
            2,
            0x7fff_fffe,
            0x7fff_ffff,
            0x8000_0000,
            0x8000_0001,
            0xffff_fffe,
            u32::MAX,
        ];
        for threshold in BOUNDARY {
            for current in BOUNDARY {
                let end = u64::from(threshold) + HALF;
                let client = if end <= MODULUS {
                    threshold <= current && u64::from(current) < end
                } else {
                    threshold <= current || u64::from(current) < end - MODULUS
                };
                assert_eq!(expired(threshold, current, None), client);
                assert_eq!(
                    expired(threshold, current, None),
                    current.wrapping_sub(threshold) as i32 >= 0
                );
                for issued in BOUNDARY {
                    let pending = if current <= issued {
                        current < threshold && threshold <= issued
                    } else {
                        current < threshold || threshold <= issued
                    };
                    assert_eq!(expired(threshold, current, Some(issued)), !pending);
                }
            }
        }
    }

    #[test]
    fn submit_advances_only_one_step_even_across_zero() {
        for (before, next) in [
            (0, 1),
            (0x7fff_ffff, 0x8000_0000),
            (u32::MAX - 1, u32::MAX),
            (u32::MAX, 0),
        ] {
            assert_eq!(advance_submit(before, next), Some(next));
            assert_eq!(advance_submit(before, before), None);
            assert_eq!(advance_submit(before, next.wrapping_add(1)), None);
            assert_eq!(advance_submit(before, before.wrapping_sub(1)), None);
        }
    }
}
