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
