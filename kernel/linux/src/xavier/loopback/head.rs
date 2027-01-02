//! Read-only observation of the running Tegra194 NVDisplay head.
//! NVIDIA L4T R32 nvdisp_t19x.c tegra_dc_get_vsync_timestamp_t19x,
//! hw_nvdisp_t19x_nvdisp.h, nvdisp_priv.h, hw_win_nvdisp.h.
//! All offsets here are bytes, including the direct Window A aliases.
//! https://github.com/OE4T/linux-tegra-4.9/blob/oe4t-patches-l4t-r32.7.4/nvidia/drivers/video/tegra/dc/nvdisp/nvdisp_t19x.c#L246-L262

pub const BASE: usize = 0x1520_0000;
pub const PAGES: [usize; 3] = [BASE, BASE + 0x1000, BASE + 0x2000];
const LOW: usize = 0xd70;
const HIGH: usize = 0xd74;
const MAX_WAIT: u64 = 110_000_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Snapshot {
    /// Command, interrupt status, read/write bank selectors and pending updates.
    pub head: [u32; 4],
    /// Sync width, back porch, active dimensions and front porch.
    pub raster: [u32; 4],
    /// ACT control, options, owner, color depth, position, output dimensions,
    /// cropped input dimensions, planar storage, kind and base lo/hi.
    pub window: [u32; 11],
}

pub fn inspect(mut read: impl FnMut(usize) -> u32) -> Snapshot {
    Snapshot {
        head: [0xc8, 0xdc, 0x100, 0x104].map(&mut read),
        raster: [0x101c, 0x1020, 0x1024, 0x1028].map(&mut read),
        window: [
            0x2838, 0x2e00, 0x2e08, 0x2e0c, 0x2e10, 0x2e14, 0x2e18, 0x2e24, 0x2f2c, 0x2f00, 0x2f34,
        ]
        .map(read),
    }
}

/// Read both halves twice in the order specified by the T194 driver.
/// A register transition in either pair invalidates this sample.
pub fn timestamp(mut read: impl FnMut(usize) -> u32) -> Option<u64> {
    let mut pair = || u64::from(read(LOW)) | (u64::from(read(HIGH)) << 32);
    let first = pair();
    (first != 0 && pair() == first).then(|| first.wrapping_mul(32))
}

/// Three observed frame boundaries and two intervals. A stopped head,
/// a stale first timestamp or the wrong mode is not a working vblank source.
pub fn observe(
    mut read: impl FnMut(usize) -> u32,
    mut now: impl FnMut() -> u64,
    mut pause: impl FnMut(),
) -> Option<[u64; 3]> {
    let start = now();
    let mut previous = timestamp(&mut read)?;
    let mut stamps = [0; 3];
    for slot in &mut stamps {
        loop {
            if now().wrapping_sub(start) >= MAX_WAIT {
                return None;
            }
            pause();
            let Some(t) = timestamp(&mut read) else {
                continue;
            };
            if t != previous {
                *slot = t;
                previous = t;
                break;
            }
        }
    }
    stamps
        .windows(2)
        .all(|w| (16_000_000..=17_500_000).contains(&w[1].wrapping_sub(w[0])))
        .then_some(stamps)
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::cell::Cell;

    #[test]
    fn only_direct_aliases_and_coherent_pairs() {
        let snap = inspect(|off| {
            assert!(PAGES.contains(&(BASE + (off & !4095))));
            off as u32
        });
        assert_eq!(snap.window[9..], [0x2f00, 0x2f34]);
        let mut samples = [u32::MAX, 1, 0, 2].into_iter();
        assert_eq!(timestamp(|_| samples.next().unwrap()), None);
        let mut samples = [5, 2, 5, 2].into_iter();
        assert_eq!(
            timestamp(|_| samples.next().unwrap()),
            Some(((2u64 << 32) | 5) * 32)
        );
    }

    #[test]
    fn demands_three_real_transitions_and_bounds_the_wait() {
        for frames in [None, Some(10_000_000), Some(16_683_360)] {
            let clock = Cell::new(0u64);
            let sample = observe(
                |offset| {
                    let ticks = 0xffff_0000 + frames.map_or(0, |n| clock.get() / n * n / 32);
                    match offset {
                        LOW => ticks as u32,
                        HIGH => (ticks >> 32) as u32,
                        _ => panic!(),
                    }
                },
                || clock.get(),
                || clock.set(clock.get() + 100_000),
            );
            assert_eq!(sample.is_some(), frames == Some(16_683_360));
            assert!(clock.get() <= MAX_WAIT);
        }
    }
}
