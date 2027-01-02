//! Fixed HDMI scanout backed by GV11B's asynchronous copy engine.
//! The firmware retains the head, timing, PHY and LUT. Userspace has
//! ordinary cached shmem. Only the driver sees the actual scanout.
extern crate alloc;
use super::{SCANOUT, dynamic, gpu, runtime};
use alloc::{boxed::Box, vec::Vec};
use core::{arch::asm, ptr};
use keruba_linux::{
    drm::{self, Device, FramePage, ReadFrame, Scanout},
    layout::PAGE,
    vfs::{Result, Vfs},
    xavier::loopback::{BYTES, PAGES},
};

const _: () = assert!(BYTES == drm::FRAME_BYTES && PAGE == size_of::<FramePage>());
const EIO: i32 = 5;

#[cfg(keruba_gv11b_gr)]
impl super::Mmu {
    /// Snapshot linear KMS buffers in the unused tail of CPU 0's private
    /// scratch table. The display still gets a copy, never a writable alias.
    pub(in crate::memory) fn snapshot_prime(
        &mut self,
        backing: &crate::memory::gpu_pages::GpuPages,
        output: &mut [FramePage],
        write: &mut drm::WritePage<'_>,
    ) -> Result<()> {
        use super::{BLOCK, KERNEL, RO, SCRATCH, publish};
        use keruba_linux::xavier::storage_window::prime::{BATCH, FIRST};

        const BASE: usize = SCRATCH + FIRST * PAGE;
        const _: () = {
            assert!(BASE + BATCH * PAGE == SCANOUT && SCANOUT < 1 << 39);
            assert!(SCRATCH.is_multiple_of(BLOCK));
        };
        let source = backing.scanout(output.len())?;
        let leaf = &mut self.tables.scratch;
        for index in FIRST..FIRST + BATCH {
            assert_eq!(leaf.get(index), 0);
        }
        for (pages, dst) in source.zip(output.chunks_mut(BATCH)) {
            for (i, &pa) in pages.iter().enumerate() {
                leaf.set(FIRST + i, pa | KERNEL | RO | 3);
            }
            publish();
            for (i, page) in dst.iter_mut().enumerate() {
                // SAFETY: one retained direct-DMA page per read-only Normal
                // leaf. The dispatcher has stopped shared-root execution and
                // completed GPU work before the snapshot. Each borrow is
                // bounded to one physical frame and ends before withdrawal.
                let va = BASE + i * PAGE;
                let bytes = unsafe { &*(va as *const [u8; PAGE]) };
                write(bytes, page);
            }
            // SAFETY: no other core uses this translation table. Complete
            // reads before withdrawal, then publish the cleared batch and
            // invalidate each VA locally across ASIDs. Wait for all of them
            // before reusing any slot or relinquishing the buffer.
            unsafe { asm!("dsb ish", options(nostack)) };
            for i in 0..pages.len() {
                leaf.set(FIRST + i, 0);
            }
            unsafe {
                asm!("dsb ishst", options(nostack));
                for i in 0..pages.len() {
                    asm!("tlbi vaae1, {}", in(reg) (BASE / PAGE + i), options(nostack));
                }
                asm!("dsb ish", "isb", options(nostack));
            }
        }
        Ok(())
    }
}

#[path = "kms/neon.rs"]
mod neon;

#[derive(Clone, Copy, PartialEq)]
enum ColorPath {
    Compare,
    Vector,
    Scalar,
}

struct Display {
    color_path: ColorPath,
    converted_copy_checked: bool,
    original: Vec<u64>,
    upload: Vec<FramePage>,
    #[cfg(not(keruba_gv11b_gr))]
    frames: Vec<u64>,
    #[cfg(keruba_gv11b_gr)]
    graphics: gpu::Hardware,
    displaying: bool,
    submitted: u64,
    timing: Option<Timing>,
    #[cfg(not(keruba_gv11b_gr))]
    stream: Option<gpu::Blitter>,
    retired: bool,
}

fn reserve<T>(count: usize) -> Result<Vec<T>> {
    let mut v = Vec::new();
    v.try_reserve_exact(count).map_err(|_| 12)?;
    Ok(v)
}

use keruba_linux::xavier::loopback::{
    head,
    refresh::{Edge, Mode, Refresh},
};

struct Timing {
    clock_khz: u32,
    tracker: core::cell::RefCell<Refresh>,
}

fn read_offset(off: usize) -> u32 {
    use keruba_linux::xavier::storage_window;
    let va = storage_window::alias(head::BASE + off).expect("display head");
    // SAFETY: only the admitted head and constant register offsets, on
    // the dispatcher. The CBoot head stays powered even during blank.
    unsafe { ptr::read_volatile(va as *const u32) }
}

fn stamp() -> Option<u64> {
    (0..4).find_map(|_| head::timestamp(read_offset))
}

fn bracket() -> Option<Edge> {
    // Anchor a sampled edge to CLOCK_MONOTONIC. Even the initial
    // calibration and recovery waits have a hardware-independent bound.
    let start = super::nanos();
    let previous = stamp()?;
    let mut before_ns = start;
    while super::nanos().wrapping_sub(start) < 55_000_000 {
        let before = super::nanos();
        let Some(current) = stamp() else { continue };
        if current != previous {
            return Some(Edge {
                stamp_ns: current,
                before_ns,
                after_ns: super::nanos(),
            });
        }
        before_ns = before;
        core::hint::spin_loop();
    }
    None
}

impl Timing {
    fn sample(&self) -> Result<drm::vblank::Sample> {
        let mut tracker = self.tracker.try_borrow_mut().map_err(|_| EIO)?;
        let current = stamp().ok_or(EIO)?;
        let seen = super::nanos();
        let v = match tracker.observe(current, seen) {
            Ok(Some(edge)) => edge,
            Ok(None) => tracker.current(),
            Err(_) => tracker.rebase(bracket().ok_or(EIO)?).map_err(|_| EIO)?,
        };
        if seen.saturating_sub(v.ns) > 50_000_000 {
            return Err(EIO);
        }
        Ok(drm::vblank::Sample {
            sequence: v.sequence,
            ns: v.ns,
        })
    }
}

/// Only the validated CBoot handoff and an independent, live HDMI
/// capture may enable this first read-only head observation.
fn observe_head() -> Option<Timing> {
    use super::ports::{
        bpmp::{Channel, Io},
        host::Bus,
    };
    use keruba_linux::xavier::storage_window;
    // SAFETY: physical boot admission validated all resources. The
    // dispatcher owns BPMP and has not started userspace or workers.
    let mut bus = unsafe {
        Bus::new(super::counter_hz(), |p| {
            storage_window::alias(p).expect("display or BPMP")
        })
    };
    let mut channel = Channel::open(&mut bus).ok()?;
    let clocks = [84, 85, 86].map(|id| channel.clock_enabled(&mut bus, id));
    let rate = channel.rate(&mut bus, 86);
    runtime::driver_log(format_args!(
        "Keruba NVDisplay clocks={clocks:?} p0_hz={rate:?}\n"
    ));
    let rate = rate.ok()?;
    if !clocks.iter().all(|clock| matches!(clock, Ok(true)))
        || !(148_300_000..=148_550_000).contains(&rate)
    {
        return None;
    }
    let mut read = |off| bus.read(head::BASE + off);
    let snap = head::inspect(&mut read);
    runtime::driver_log(format_args!("Keruba NVDisplay head0={snap:x?}\n"));
    let stamps = head::observe(read, super::nanos, core::hint::spin_loop);
    runtime::driver_log(format_args!("Keruba NVDisplay VSYNC_ns={stamps:?}\n"));
    let mode = Mode::from_raster(snap.raster, rate)?;
    if snap.raster != [0x5002c, 0x240094, 0x4380780, 0x40058]
        || mode.totals() != (2200, 1125)
        || !stamps?
            .windows(2)
            .all(|s| (s[1] - s[0]).abs_diff(mode.period_ns()) <= 2_000)
    {
        return None;
    }
    let edge = bracket()?;
    let tracker = Refresh::new(mode, edge, 1).ok()?;
    let clock_khz = ((rate + 500) / 1000) as u32;
    runtime::driver_log(format_args!(
        "Keruba DRM vblank kHz={clock_khz} period_ns={} bracket_ns={}\n",
        mode.period_ns(),
        edge.after_ns - edge.before_ns
    ));
    Some(Timing {
        clock_khz,
        tracker: core::cell::RefCell::new(tracker),
    })
}

pub(crate) fn install_drm(
    fs: &mut Vfs<'_>,
    live_hdmi: bool,
    #[cfg(keruba_gv11b_gr)] graphics: gpu::Hardware,
) -> Result<Option<Device>> {
    // Only a physical boot that passed resource validation, swatch
    // readback and power release can claim this privileged mapping.
    if !gpu::claim() {
        return Ok(None);
    }
    let timing = live_hdmi.then(observe_head).flatten();
    let mut upload = reserve(PAGES)?;
    let mut frames = reserve(PAGES)?;
    let mut original = reserve(BYTES / 8)?;
    upload.resize(PAGES, FramePage([0; PAGE]));
    for p in &upload {
        frames.push(dynamic::table_address(p.0.as_ptr().addr()));
    }
    for i in 0..BYTES / 8 {
        // SAFETY: exclusively owned, aligned 64-bit device reads bounded
        // by the preflighted, reserved CBoot image on CPU 0.
        original.push(unsafe { ptr::read_volatile((SCANOUT as *const u64).add(i)) });
    }
    runtime::driver_log(format_args!(
        "Keruba DRM saved={} upload={} pages first={:#x} last={:#x}\n",
        BYTES,
        PAGES,
        frames[0],
        frames[PAGES - 1]
    ));
    #[cfg(keruba_gv11b_gr)]
    // SAFETY: upload never resizes. Drop detaches before freeing it,
    // including the case where installing the card node fails.
    unsafe {
        graphics.attach_display(frames)?;
    }
    let display = Box::new(Display {
        color_path: ColorPath::Compare,
        converted_copy_checked: false,
        original,
        upload,
        #[cfg(not(keruba_gv11b_gr))]
        frames,
        #[cfg(keruba_gv11b_gr)]
        graphics,
        submitted: 0,
        displaying: false,
        timing,
        #[cfg(not(keruba_gv11b_gr))]
        stream: None,
        retired: false,
    });
    Ok(Some(Device::new(fs.install_drm()?, display)))
}

impl Drop for Display {
    fn drop(&mut self) {
        if self.displaying {
            self.restore();
        }
        #[cfg(keruba_gv11b_gr)]
        self.graphics.detach_display();
    }
}

impl Display {
    fn stop(&mut self) {
        self.displaying = false;
        #[cfg(keruba_gv11b_gr)]
        {
            self.retired |= !self.graphics.finish_display();
        }
        #[cfg(not(keruba_gv11b_gr))]
        if let Some(stream) = self.stream.take() {
            self.retired |= !stream.stop();
        }
    }

    fn write_original(&self, blank: bool) {
        for (i, word) in self.original.iter().enumerate() {
            let pixel = if blank { 0xff00_0000_ff00_0000 } else { *word };
            // SAFETY: the driver is idle and CPU 0 has exclusive use of
            // this device alias. Every store is within the saved image.
            unsafe { ptr::write_volatile((SCANOUT as *mut u64).add(i), pixel) };
        }
        // SAFETY: finish the Device stores before the next job or return.
        unsafe { asm!("dsb sy", options(nostack)) };
    }

    fn stage(&mut self, read: &mut ReadFrame<'_>, gamma: &drm::gamma::Gamma) -> Result<()> {
        let color = drm::rgb::Conversion::from_gamma(gamma);
        if self.color_path != ColorPath::Scalar
            && let Some(curve) = color.shared_curve()
        {
            let lut = neon::Table(curve);
            // With PRIME, transform directly from the pinned read-only
            // source. Check this path independently of in-place conversion.
            let mut wrong_pages = 0;
            let check = !self.converted_copy_checked;
            let mut copy = |bytes: &[u8; PAGE], dst: &mut FramePage| {
                lut.copy_page(bytes, &mut dst.0);
                if check {
                    let mut expected = FramePage(*bytes);
                    color.apply_page(&mut expected);
                    if dst.0 != expected.0 {
                        wrong_pages += 1;
                        *dst = expected;
                    }
                }
            };
            let target = drm::Upload::with_converter(&mut self.upload, &mut copy);
            if read(target)? == drm::Encoding::Converted {
                if check {
                    self.converted_copy_checked = true;
                    if wrong_pages != 0 {
                        self.color_path = ColorPath::Scalar;
                    }
                    runtime::driver_log(format_args!(
                        "Keruba DRM NEON checked_bytes={BYTES} wrong_pages={wrong_pages} source=PRIME\n"
                    ));
                }
                return Ok(());
            }
            if self.color_path == ColorPath::Vector {
                for page in &mut self.upload {
                    lut.apply(&mut page.0);
                }
                return Ok(());
            }
            // Compare the complete first eligible frame before presenting.
            // Use the reference result on any mismatch, now and thereafter.
            let mut wrong_pages = 0;
            for page in &mut self.upload {
                let mut expected = page.clone();
                color.apply_page(&mut expected);
                lut.apply(&mut page.0);
                if page.0 != expected.0 {
                    wrong_pages += 1;
                    *page = expected;
                }
            }
            self.color_path = if wrong_pages == 0 {
                ColorPath::Vector
            } else {
                ColorPath::Scalar
            };
            runtime::driver_log(format_args!(
                "Keruba DRM NEON checked_bytes={BYTES} wrong_pages={wrong_pages}\n"
            ));
        } else {
            // Independent CRTC ramps always use the three scalar tables.
            if read(drm::Upload::new(&mut self.upload))? != drm::Encoding::Xrgb {
                return Err(EIO);
            }
            for page in &mut self.upload {
                color.apply_page(page);
            }
        }
        Ok(())
    }

    fn compare(&self) -> usize {
        let mut wrong = 0;
        for (page, bytes) in self.upload.iter().enumerate() {
            for (i, expected) in bytes.0.chunks_exact(8).enumerate() {
                let index = page * (PAGE / 8) + i;
                // SAFETY: GET and the CE system-scope fence both completed.
                // Same validated, bounded reads as the original snapshot.
                let got = unsafe { ptr::read_volatile((SCANOUT as *const u64).add(index)) };
                wrong += usize::from(got.to_le_bytes() != expected);
            }
        }
        wrong
    }
}

impl Scanout for Display {
    fn maintain(&self, _now: u64) {
        if let Some(clock) = &self.timing
            && let Some(ts) = stamp()
            && let Ok(mut tracker) = clock.tracker.try_borrow_mut()
        {
            let _ = tracker.maintain(ts, super::nanos());
        }
    }

    fn clock_khz(&self) -> u32 {
        self.timing
            .as_ref()
            .map_or(148_500, |clock| clock.clock_khz)
    }

    fn vblank(&self) -> Result<drm::vblank::Sample> {
        self.timing.as_ref().ok_or(95)?.sample()
    }

    fn present(&mut self, read: &mut ReadFrame<'_>, gamma: &drm::gamma::Gamma) -> Result<()> {
        if self.retired {
            return Err(EIO);
        }
        let start = super::nanos();
        self.stage(read, gamma)?;
        let staged = super::nanos();
        #[cfg(not(keruba_gv11b_gr))]
        if self.stream.is_none() {
            // SAFETY: exclusive CPU 0 dispatcher. The allocation stays
            // pinned through stop, including blank, restore and Drop.
            // Between submissions the idle channel has no published work.
            self.stream = unsafe { gpu::Blitter::start(Some(&self.frames)) };
        }
        #[cfg(not(keruba_gv11b_gr))]
        let mut ok = self.stream.as_mut().is_some_and(gpu::Blitter::blit);
        #[cfg(keruba_gv11b_gr)]
        let mut ok = self.graphics.blit();
        self.displaying = ok;
        let completed = super::nanos();
        self.submitted = self.submitted.saturating_add(1);
        if self.submitted == 2 || self.submitted == 3 || self.submitted.is_multiple_of(64) {
            runtime::driver_log(format_args!(
                "Keruba DRM job={} stage_us={} submit_us={}\n",
                self.submitted,
                (staged - start) / 1000,
                (completed - staged) / 1000
            ));
        }
        if ok && self.submitted == 1 {
            let wrong = self.compare();
            runtime::driver_log(format_args!(
                "Keruba DRM first blit checked_bytes={BYTES} wrong_u64={wrong}\n"
            ));
            ok = wrong == 0;
        }
        if !ok {
            self.retired = true;
            self.restore();
            return Err(EIO);
        }
        Ok(())
    }

    fn restore(&mut self) {
        self.stop();
        self.write_original(false);
    }

    fn blank(&mut self) {
        self.stop();
        self.write_original(true);
    }
}
