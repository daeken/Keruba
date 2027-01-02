//! One HD60 Pro on the Xavier's C5 slot. Only CPU 0 has the two BAR
//! pages and controller aliases. No endpoint register is user-mapped.
use super::{
    Uart, nanos,
    ports::{
        bpmp::{Channel, Io},
        host::Bus,
        pcie,
    },
    runtime::driver_log,
};
use keruba_linux::xavier::{storage_map::c5, storage_window};

#[path = "../../../xavier/hd60.rs"]
mod hd60;

#[cfg(feature = "xavier-hdmi-test")]
#[path = "calibration.rs"]
mod calibration;

struct Hardware {
    bus: Bus,
    endpoint: pcie::c5::Endpoint,
}

impl hd60::Bus for Hardware {
    fn read(&mut self, offset: usize) -> u32 {
        self.bus.read(c5::BAR0 + offset)
    }
    fn write(&mut self, offset: usize, value: u32) {
        self.bus.write(c5::BAR0 + offset, value)
    }
    fn controller(&mut self, offset: usize) -> u32 {
        self.bus.read(c5::BAR5 + offset)
    }
    fn configure(&mut self, offset: usize, value: u32) {
        self.bus.write(c5::BAR5 + offset, value)
    }
    fn barrier(&mut self) {
        self.bus.barrier()
    }
    fn delay_us(&mut self, us: u32) {
        self.bus.delay_us(us)
    }
    fn trace(&mut self, label: &'static str, a: u32, b: u32, c: u32) {
        driver_log(format_args!("Keruba HD60 {label} {a:#x} {b:#x} {c:#x}\n"));
    }
}

use crate::video::{Device, Source};
use core::{arch::asm, ptr};
use keruba_linux::vfs::Result as IoResult;

impl hd60::Dma for Hardware {
    fn master(&mut self, enable: bool) -> bool {
        let result = self.endpoint.master(&mut self.bus, enable);
        driver_log(format_args!(
            "Keruba PCIe C5 DMA {} {result:?}\n",
            if enable { "on" } else { "off" }
        ));
        result.is_ok()
    }
    fn request_preview(&mut self) {
        let pa = storage_window::alias(c5::BAR0 + 0x50).expect("preview throttle");
        // SAFETY: one byte in the same admitted, CPU-0-only Device page.
        unsafe { ptr::write_volatile(pa as *mut u8, 0) };
    }
}

// The low, identity-mapped image is outside every frame allocator.
// Keep this entire allocation pinned, even after a failed device stop.
#[repr(align(4096))]
struct Ring([u64; hd60::DMA_BYTES / 8]);
static mut RING: Ring = Ring([0; hd60::DMA_BYTES / 8]);
const EMPTY: u64 = 0xcf26_9da7_4530_b118;

/// The MMU maps this region as normal RAM. Clean before starting
/// the device. Only invalidate an aligned, completed slot thereafter.
unsafe fn cache(base: *mut u64, len: usize, clean: bool) {
    // SAFETY: the caller supplies the page-aligned ring. Each instruction
    // names a line inside it. No CPU borrow is live while the device owns it.
    unsafe {
        let ctr: usize;
        asm!("mrs {}, ctr_el0",out(reg) ctr, options(nostack,preserves_flags));
        let line = 4 << ((ctr >> 16) & 15);
        asm!("dsb sy", options(nostack, preserves_flags));
        for i in (0..len).step_by(line) {
            let addr = base.cast::<u8>().add(i);
            if clean {
                asm!("dc civac, {}",in(reg)addr,options(nostack,preserves_flags));
            } else {
                asm!("dc ivac, {}",in(reg)addr,options(nostack,preserves_flags));
            }
        }
        asm!("dsb sy", options(nostack, preserves_flags));
    }
}

const EIO: i32 = 5;
const COPY_WINDOW: u64 = 40_000_000;

struct Driver {
    hw: Hardware,
    mode: hd60::Mode,
    format: hd60::Format,
    active: bool,
    previous: u64,
    frames: u64,
    late: u64,
    slots: u8,
    max_poll_us: u64,
    max_copy_us: u64,
    #[cfg(feature = "xavier-hdmi-test")]
    test: Option<calibration::Test>,
}

impl Driver {
    fn error(error: hd60::Error) -> i32 {
        driver_log(format_args!("Keruba HDMI capture {error:?}\n"));
        EIO
    }

    fn copy(&mut self, idx: usize, frame: &mut [u8]) -> IoResult<()> {
        if idx >= hd60::SLOTS
            || frame.len() != self.format.bytes()
            || frame.len() > hd60::SLOT_BYTES
            || !frame.len().is_multiple_of(8)
        {
            return Err(EIO);
        }
        // SAFETY: the four DMA slots are disjoint, page-aligned and
        // permanently pinned. Only read the completed slot, never issue
        // writes to the ring or create RAM references into it.
        let start = unsafe {
            let slot = (&raw mut RING.0)
                .cast::<u64>()
                .add(idx * (hd60::SLOT_BYTES / 8));
            cache(slot, hd60::SLOT_BYTES, false);
            slot
        };
        for (i, dest) in frame.chunks_exact_mut(8).enumerate() {
            // SAFETY: the checked frame length fits this slot. Access
            // storage shared with the card only through volatile loads.
            let word = unsafe { ptr::read_volatile(start.add(i)) };
            if word == EMPTY {
                driver_log(format_args!(
                    "Keruba HD60 incomplete slot={idx} offset={}\n",
                    i * 8
                ));
                return Err(EIO);
            }
            dest.copy_from_slice(&word.to_le_bytes());
        }
        self.hw.bus.barrier();
        Ok(())
    }
}

impl Source for Driver {
    fn start(&mut self, first: &mut [u8]) -> IoResult<()> {
        hd60::Card::resume(&mut self.hw)
            .start(self.mode)
            .map_err(Self::error)?;
        self.active = true;
        // START may block in the mailbox. Discard that notification,
        // just as for a reader coming back after a long idle period.
        self.next(None)?;
        for _ in 0..2000 {
            self.hw.bus.delay_us(1000);
            if self.next(Some(first))? {
                #[cfg(feature = "xavier-hdmi-test")]
                if self.format == hd60::Format::FullHd {
                    // SAFETY: in this diagnostic image the physical boot
                    // preflight and page tables cover exactly one surface.
                    self.test = unsafe { calibration::Test::begin(first) };
                }
                return Ok(());
            }
        }
        Err(EIO)
    }

    #[cfg(feature = "xavier-hdmi-test")]
    fn tick(&mut self, now: u64) {
        if self.test.as_mut().is_some_and(|t| t.finished(now)) {
            self.test = None;
        }
    }

    fn next(&mut self, frame: Option<&mut [u8]>) -> IoResult<bool> {
        let now = nanos();
        let previous = core::mem::replace(&mut self.previous, now);
        let mut card = hd60::Card::resume(&mut self.hw);
        let Some(frame) = frame else {
            card.request().map_err(Self::error)?;
            return Ok(false);
        };
        let Some(index) = card.completed().map_err(Self::error)? else {
            return Ok(false);
        };
        // At the maximum admitted rate of 60 Hz the other three slots
        // take 50 ms before hardware can reuse this one. Time from the
        // preceding poll, including possible delay before notification.
        // Discard the result if the copy might overlap ring wrap.
        let delay = now.saturating_sub(previous);
        self.max_poll_us = self.max_poll_us.max(delay / 1000);
        let mut copying = 0;
        if delay < COPY_WINDOW {
            self.copy(index, frame)?;
            let end = nanos();
            copying = end.saturating_sub(now);
            self.max_copy_us = self.max_copy_us.max(copying / 1000);
            let elapsed = end.saturating_sub(previous);
            if elapsed < COPY_WINDOW {
                self.frames += 1;
                self.slots |= 1 << index;
                if self.frames <= 8 || self.frames.is_power_of_two() {
                    driver_log(format_args!(
                        "Keruba HDMI frame={} slot={index} I420 bytes={} bound_us={}\n",
                        self.frames,
                        frame.len(),
                        elapsed / 1000
                    ));
                }
                return Ok(true);
            }
        }
        self.late += 1;
        if self.late.is_power_of_two() {
            driver_log(format_args!(
                "Keruba HDMI late={} poll_us={} copy_us={}\n",
                self.late,
                delay / 1000,
                copying / 1000
            ));
        }
        hd60::Card::resume(&mut self.hw)
            .request()
            .map_err(Self::error)?;
        self.previous = nanos();
        Ok(false)
    }
}

impl Drop for Driver {
    fn drop(&mut self) {
        #[cfg(feature = "xavier-hdmi-test")]
        drop(self.test.take());
        if self.active {
            driver_log(format_args!(
                "Keruba HDMI max_poll_us={} max_copy_us={}\n",
                self.max_poll_us, self.max_copy_us
            ));
            let stopped = hd60::Card::resume(&mut self.hw).stop();
            driver_log(format_args!(
                "Keruba HDMI frames={} slots={:#x} late={} stop={stopped:?}\n",
                self.frames, self.slots, self.late
            ));
        }
    }
}

fn prepare(hw: &mut Hardware, base: usize) -> Result<(hd60::Mode, hd60::Format), hd60::Error> {
    let mut card = hd60::Card::connect(hw, c5::BUS_BAR0)?;
    let m = card.lock()?;
    driver_log(format_args!(
        "Keruba HDMI {}x{}p{} {}\n",
        m.width,
        m.height,
        m.fps,
        if m.yuv { "YCbCr" } else { "RGB" }
    ));
    // Only RGB is converted to the BT.709 limited-range format that
    // the device reports. A YCbCr source needs its own metadata checks.
    if m.yuv {
        return Err(hd60::Error::Protocol);
    }
    Ok((m, card.prepare(m, base)?))
}

/// # Safety
/// Exactly once after final MMU activation on the validated P2822 board.
/// The caller keeps the boot CPU as sole owner of the slot and BPMP.
pub(super) unsafe fn inspect(uart: &Uart, hz: u64) -> Option<Device> {
    uart.write_line("Keruba PCIe C5 starting");
    // SAFETY: preflight admits this controller's layout and CPU 0 owns it.
    let mut bus = unsafe { Bus::new(hz, |pa| storage_window::alias(pa).expect("C5 register")) };
    let mut fw = match Channel::open(&mut bus) {
        Ok(channel) => channel,
        Err(e) => {
            uart.write_args(format_args!("Keruba C5 BPMP {e:?}\n"));
            return None;
        }
    };
    let endpoint = match pcie::c5::open(&mut bus, &mut fw, |key, val| {
        if let Ok(key) = core::str::from_utf8(key) {
            uart.write_args(format_args!("Keruba {key} {val:#x}\n"));
        }
    }) {
        Ok(ep) => ep,
        Err(e) => {
            uart.write_args(format_args!("Keruba C5 unavailable {e:?}\n"));
            return None;
        }
    };
    uart.write_line("Keruba PCIe C5 Gen1 x1 Elgato HD60 Pro");
    let mut hw = Hardware { bus, endpoint };
    // SAFETY: single boot claim. No device can yet access this area.
    let data = unsafe { (&raw mut RING.0).cast::<u64>() };
    for i in 0..hd60::DMA_BYTES / 8 {
        // SAFETY: writing the entire known, exclusive boot arena.
        unsafe { ptr::write(data.add(i), EMPTY) }
    }
    // SAFETY: no other aliases or writers.
    unsafe { cache(data, hd60::DMA_BYTES, true) }
    let (mode, format) = match prepare(&mut hw, data.addr()) {
        Ok(v) => v,
        Err(error) => {
            let off = hw.endpoint.master(&mut hw.bus, false);
            uart.write_args(format_args!(
                "Keruba HDMI capture {error:?} DMA off {off:?}\n"
            ));
            return None;
        }
    };
    let driver = Driver {
        hw,
        mode,
        format,
        active: false,
        previous: 0,
        frames: 0,
        late: 0,
        slots: 0,
        max_poll_us: 0,
        max_copy_us: 0,
        #[cfg(feature = "xavier-hdmi-test")]
        test: None,
    };
    Device::new(driver, mode.width, mode.height, format.header())
        .map_err(|err| {
            uart.write_args(format_args!("Keruba HDMI buffer errno {err}\n"));
        })
        .ok()
}
