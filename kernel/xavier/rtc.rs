//! Read-only Tegra RTC snapshots.
//! Register layout reference from https://raw.githubusercontent.com/torvalds/linux/master/drivers/rtc/rtc-tegra.c
use core::hint::spin_loop;

pub const BASE: usize = 0x0c2a_0000;
pub const SIZE: usize = 0x1_0000;
pub const COMPATIBLE: &[u8] = b"nvidia,tegra18-rtc";

const BUSY: usize = 0x04;
const SHADOW_SECONDS: usize = 0x0c;
const MILLISECONDS: usize = 0x10;
const BUSY_BIT: u32 = 1;
const POLL_LIMIT: usize = 1024;

/// Sample the device once, returning nanoseconds since the Unix epoch.
/// The caller serializes access to the seconds latch and supplies ordered,
/// 32-bit reads at offsets in the first register page.
pub fn snapshot(mut read: impl FnMut(usize) -> u32) -> Option<u64> {
    for _ in 0..POLL_LIMIT {
        if read(BUSY) & BUSY_BIT == 0 {
            // Reading milliseconds captures the corresponding seconds.
            let ms = read(MILLISECONDS);
            let seconds = read(SHADOW_SECONDS);
            if read(BUSY) & BUSY_BIT == 0 {
                return (ms < 1000)
                    .then(|| u64::from(seconds) * 1_000_000_000 + u64::from(ms) * 1_000_000);
            }
        }
        spin_loop();
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scripted(registers: &[(usize, u32)]) -> Option<u64> {
        let mut registers = registers.iter();
        let value = snapshot(|offset| {
            let &(expected, data) = registers.next().unwrap();
            assert_eq!(offset, expected);
            data
        });
        assert!(registers.next().is_none());
        value
    }

    #[test]
    fn reads_milliseconds_before_the_seconds_latched_at_rollover() {
        for (seconds, ms, expected) in [
            (7, 999, 7_999_000_000),
            (8, 0, 8_000_000_000),
            (u32::MAX, 999, 4_294_967_295_999_000_000),
            (0, 0, 0),
        ] {
            assert_eq!(
                scripted(&[
                    (BUSY, 0),
                    (MILLISECONDS, ms),
                    (SHADOW_SECONDS, seconds),
                    (BUSY, 0)
                ]),
                Some(expected),
            );
        }
    }

    #[test]
    fn retries_busy_registers_and_discards_a_sample_if_busy_reappears() {
        assert_eq!(
            scripted(&[
                (BUSY, BUSY_BIT),
                (BUSY, 0),
                (MILLISECONDS, 999),
                (SHADOW_SECONDS, 7),
                (BUSY, BUSY_BIT),
                (BUSY, 0),
                (MILLISECONDS, 0),
                (SHADOW_SECONDS, 8),
                (BUSY, 0),
            ]),
            Some(8_000_000_000),
        );
    }

    #[test]
    fn rejects_invalid_milliseconds_and_bounds_persistent_busy() {
        for ms in [1000, u32::MAX] {
            assert_eq!(
                scripted(&[
                    (BUSY, 0),
                    (MILLISECONDS, ms),
                    (SHADOW_SECONDS, 42),
                    (BUSY, 0)
                ]),
                None,
            );
        }
        let mut polls = 0;
        assert_eq!(
            snapshot(|offset| {
                assert_eq!(offset, BUSY);
                polls += 1;
                u32::MAX
            }),
            None,
        );
        assert_eq!(polls, POLL_LIMIT);
    }
}

/// Binary 24-hour calendar at MAX20024 RTC offsets 0x07 through 0x0d.
/// Years represent 2000 through 2099. The weekday is a one-hot value.
/// Reject impossible dates instead of silently rolling into the next month.
pub fn calendar_ns(registers: [u8; 7]) -> Option<u64> {
    let [second, minute, hour, weekday, month, year, day] = registers;
    let (second, minute, hour) = (second & 127, minute & 127, hour & 31);
    let (month, year, day) = (month & 15, year & 127, day & 31);
    if second >= 60
        || minute >= 60
        || hour >= 24
        || !(weekday & 127).is_power_of_two()
        || !(1..=12).contains(&month)
        || year >= 100
    {
        return None;
    }
    let february = if year.is_multiple_of(4) { 29 } else { 28 };
    let lengths = [31, february, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31];
    let i = usize::from(month - 1);
    if day == 0 || day > lengths[i] {
        return None;
    }
    let y = u64::from(year);
    let days = 365 * y
        + y.div_ceil(4)
        + lengths[..i].iter().map(|&n| u64::from(n)).sum::<u64>()
        + u64::from(day - 1);
    let seconds = 946_684_800
        + ((days * 24 + u64::from(hour)) * 60 + u64::from(minute)) * 60
        + u64::from(second);
    Some(seconds * 1_000_000_000)
}

#[cfg(test)]
mod calendar_tests {
    use super::*;
    #[test]
    fn pmic_calendar_covers_real_utc_boundaries() {
        for (data, secs) in [
            ([0, 0, 0, 64, 1, 0, 1], 946_684_800u64),
            ([59, 59, 23, 4, 2, 0, 29], 951_868_799),
            ([0, 0, 0, 8, 3, 0, 1], 951_868_800),
            ([0, 0, 0, 64, 1, 27, 2], 1_798_848_000),
            ([59, 59, 23, 16, 12, 99, 31], 4_102_444_799),
        ] {
            assert_eq!(calendar_ns(data), Some(secs * 1_000_000_000));
        }
        for bad in [
            [0, 0, 0, 1, 2, 27, 29],
            [0, 0, 0, 1, 6, 27, 31],
            [60, 0, 0, 1, 1, 27, 1],
            [1, 60, 0, 1, 1, 27, 1],
            [1, 0, 24, 1, 1, 27, 1],
            [1, 0, 0, 3, 1, 27, 1],
            [1, 0, 0, 0, 1, 27, 1],
            [1, 0, 0, 1, 0, 27, 1],
            [1, 0, 0, 1, 13, 27, 1],
            [1, 0, 0, 1, 1, 100, 1],
            [1, 0, 0, 1, 1, 27, 0],
        ] {
            assert_eq!(calendar_ns(bad), None);
        }
    }
}
