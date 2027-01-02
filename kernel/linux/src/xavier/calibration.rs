//! Removable test source for the physical loopback. It operates entirely
//! on the CBoot side, with no dependency on read requests or DMA slots.
//! Never changes a display register, mode, power setting or persistent data.
extern crate alloc;
use super::super::SCANOUT;
use super::{driver_log, nanos};
use alloc::vec::Vec;
use core::{arch::asm, ptr};
#[cfg(not(feature = "xavier-gpu"))]
use keruba_linux::xavier::loopback::chart;
use keruba_linux::xavier::loopback::{HEIGHT, WIDTH};

const PIXELS: usize = WIDTH * HEIGHT;
#[cfg(not(feature = "xavier-gpu"))]
const STEP_NS: u64 = 250_000_000;
const LIMIT: u64 = 120_000_000_000;
const _: () = assert!(SCANOUT.is_multiple_of(8) && WIDTH.is_multiple_of(2));

pub(super) struct Test {
    saved: Vec<u64>,
    #[cfg(not(feature = "xavier-gpu"))]
    chart: Vec<u32>,
    start: u64,
    #[cfg(not(feature = "xavier-gpu"))]
    step: u64,
    changes: u32,
}

fn allocated<T: Default + Clone>(len: usize) -> Option<Vec<T>> {
    let mut v = Vec::new();
    v.try_reserve_exact(len).ok()?;
    v.resize(len, T::default());
    Some(v)
}

impl Test {
    /// # Safety
    /// The boot CPU exclusively owns the privileged alias of the exact
    /// 32-bit, pitch-linear 1920x1080 CBoot surface, until reset.
    pub(super) unsafe fn begin(first: &[u8]) -> Option<Self> {
        if first.len() != PIXELS * 3 / 2 {
            return None;
        }
        let mut saved: Vec<u64> = allocated(PIXELS / 2)?;
        #[cfg(not(feature = "xavier-gpu"))]
        let mut chart: Vec<u32> = allocated(PIXELS)?;
        #[cfg(not(feature = "xavier-gpu"))]
        chart::draw(&mut chart);
        let begin = nanos();
        for (i, pixel) in saved.iter_mut().enumerate() {
            // SAFETY: aligned device loads within the validated scanout.
            *pixel = unsafe { ptr::read_volatile((SCANOUT as *const u64).add(i)) };
        }
        // Check a grid against the independently captured boot image. This
        // test kit has a high-contrast splash. Refuse other scenes, a
        // different pitch, a blank buffer or a distinct video source.
        let (mut light, mut dark, mut wrong) = (0, 0, 0);
        for y in (4..HEIGHT).step_by(8) {
            for x in (4..WIDTH).step_by(8) {
                let i = y * WIDTH + x;
                let [r, g, b, _, ..] = saved[i / 2].to_le_bytes();
                let rgb = r.max(g).max(b);
                if first[i] < 48 {
                    dark += 1;
                    wrong += usize::from(rgb > 64);
                } else if first[i] > 175 {
                    light += 1;
                    wrong += usize::from(rgb < 142);
                }
            }
        }
        driver_log(format_args!(
            "Keruba loopback original light={light} dark={dark} mismatch={wrong} read_us={}\n",
            (nanos() - begin) / 1000
        ));
        if light < 20_000 || dark < 1000 || wrong * 100 > (light + dark) * 2 {
            driver_log(format_args!("Keruba loopback skipped scanout mismatch\n"));
            return None;
        }
        let mut test = Self {
            saved,
            #[cfg(not(feature = "xavier-gpu"))]
            chart,
            start: 0,
            #[cfg(not(feature = "xavier-gpu"))]
            step: 0,
            changes: 0,
        };
        let now = nanos();
        #[cfg(not(feature = "xavier-gpu"))]
        {
            test.paint(0, HEIGHT);
            driver_log(format_args!(
                "Keruba loopback 1920x1080 RGB bars step_ms=250 duration_s=120 paint_us={}\n",
                (nanos() - now) / 1000
            ));
        }
        #[cfg(feature = "xavier-gpu")]
        {
            use keruba_linux::xavier::loopback::sunset;
            // Generate an independent comparison buffer only. No CPU path
            // copies these pixels to scanout in the GPU-enabled image.
            let mut expected: Vec<u32> = allocated(PIXELS)?;
            let count = sunset::draw(|[x, y, w, h], pixel| {
                for row in (y as usize)..((y + h) as usize) {
                    expected[row * WIDTH + x as usize..row * WIDTH + (x + w) as usize].fill(pixel);
                }
                Some(())
            })?;
            // SAFETY: this diagnostic image owns precisely the saved
            // surface and the HDMI source just matched the active scene.
            if !unsafe { super::super::gpu::sunset() } {
                driver_log(format_args!("Keruba loopback GPU job declined\n"));
                return None;
            }
            let drawn = nanos();
            let mut mismatches = 0;
            for (i, pair) in expected.chunks_exact(2).enumerate() {
                // SAFETY: the hardware channel has been removed and the
                // power domain released. The validated CPU alias is live.
                let actual = unsafe { ptr::read_volatile((SCANOUT as *const u64).add(i)) };
                mismatches += usize::from(actual as u32 != pair[0]);
                mismatches += usize::from((actual >> 32) as u32 != pair[1]);
            }
            driver_log(format_args!(
                "Keruba loopback GPU sunset fills={count} pixels={PIXELS} mismatch={mismatches} duration_s=120 setup_us={} check_us={}\n",
                (drawn - now) / 1000,
                (nanos() - drawn) / 1000
            ));
            if mismatches != 0 {
                return None;
            }
            test.changes = 1;
        }
        test.start = nanos();
        Some(test)
    }

    #[cfg(not(feature = "xavier-gpu"))]
    fn paint(&self, y: usize, lines: usize) {
        let base = y * WIDTH;
        let slice = &self.chart[base..base + lines * WIDTH];
        let mut offset = base / 2;
        for pair in slice.chunks_exact(2) {
            let value = u64::from(pair[0]) | (u64::from(pair[1]) << 32);
            // SAFETY: this private owner writes only full aligned pairs of
            // the in-bounds scan lines. The display only reads the surface.
            unsafe { ptr::write_volatile((SCANOUT as *mut u64).add(offset), value) };
            offset += 1;
        }
        // SAFETY: finish device writes before reporting the new step.
        unsafe { asm!("dsb sy", options(nostack, preserves_flags)) };
    }

    pub(super) fn finished(&mut self, now: u64) -> bool {
        let age = now.saturating_sub(self.start);
        if age >= LIMIT {
            return true;
        }
        #[cfg(not(feature = "xavier-gpu"))]
        {
            let step = age / STEP_NS;
            if step != self.step {
                self.step = step;
                let start = chart::Y * WIDTH;
                chart::marker(
                    &mut self.chart[start..start + chart::MARKER_H * WIDTH],
                    (step % 16) as usize,
                );
                self.paint(chart::Y, chart::MARKER_H);
                self.changes += 1;
            }
        }
        false
    }
}

impl Drop for Test {
    fn drop(&mut self) {
        for (i, &pair) in self.saved.iter().enumerate() {
            // SAFETY: the same CPU-0 alias remains installed until reset.
            unsafe { ptr::write_volatile((SCANOUT as *mut u64).add(i), pair) };
        }
        // SAFETY: finish all writes before comparing with the backup.
        unsafe { asm!("dsb sy", options(nostack, preserves_flags)) };
        let restored = self.saved.iter().enumerate().all(|(i, &pair)| {
            // SAFETY: read exactly the saved number of pairs from the alias.
            unsafe { ptr::read_volatile((SCANOUT as *const u64).add(i)) == pair }
        });
        driver_log(format_args!(
            "Keruba loopback changes={} original restored={restored}\n",
            self.changes
        ));
    }
}
