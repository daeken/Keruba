//! One HD60 Pro on the Xavier's C5 slot. Only CPU 0 has the two BAR
//! pages and controller aliases. No endpoint register is user-mapped.
use super::{
    Uart,
    ports::{
        bpmp::{Channel, Io},
        host::Bus,
        pcie,
    },
};
use keruba_linux::xavier::{storage_map::c5, storage_window};

#[path = "../../../xavier/hd60.rs"]
mod hd60;

struct Hardware<'a> {
    bus: Bus,
    endpoint: pcie::c5::Endpoint,
    uart: &'a Uart,
}

impl hd60::Bus for Hardware<'_> {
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
        self.uart
            .write_args(format_args!("Keruba HD60 {label} {a:#x} {b:#x} {c:#x}\n"));
    }
}

extern crate alloc;
use alloc::vec::Vec;
use core::{arch::asm, ptr};

impl hd60::Dma for Hardware<'_> {
    fn master(&mut self, enable: bool) -> bool {
        let result = self.endpoint.master(&mut self.bus, enable);
        self.uart.write_args(format_args!(
            "Keruba PCIe C5 DMA {} {result:?}\n",
            if enable { "on" } else { "off" }
        ));
        result.is_ok()
    }
}

// The low, identity-mapped image is outside every frame allocator.
// Keep this entire allocation pinned, even after a failed device stop.
#[repr(align(4096))]
struct Ring([u64; hd60::DMA_BYTES / 8]);
static mut RING: Ring = Ring([0; hd60::DMA_BYTES / 8]);
const EMPTY: u64 = 0xcf26_9da7_4530_b118;

/// The MMU maps this private region as normal RAM. Clean before
/// starting the device, then invalidate only after disabling mastering.
unsafe fn cache(base: *mut u64, clean: bool) {
    // SAFETY: the caller supplies the page-aligned ring. Each instruction
    // names a line inside it. No CPU borrow is live while the device owns it.
    unsafe {
        let ctr: usize;
        asm!("mrs {}, ctr_el0",out(reg) ctr, options(nostack,preserves_flags));
        let line = 4 << ((ctr >> 16) & 15);
        asm!("dsb sy", options(nostack, preserves_flags));
        for i in (0..hd60::DMA_BYTES).step_by(line) {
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

unsafe fn snapshot(
    hw: &mut Hardware<'_>,
    data: *mut u64,
    idx: usize,
    format: hd60::Format,
) -> Option<Vec<u8>> {
    if idx >= hd60::SLOTS || format.bytes() > hd60::SLOT_BYTES {
        return None;
    }
    // SAFETY: DMA stopped, the checked slot is contained in RING and
    // both supported formats have a whole number of 64-bit words.
    let start = unsafe { data.add(idx * (hd60::SLOT_BYTES / 8)) };
    let mut frame = Vec::new();
    frame
        .try_reserve_exact(format.header().len() + format.bytes())
        .ok()?;
    frame.extend_from_slice(format.header());
    for i in 0..format.bytes() / 8 {
        // SAFETY: CPU owns the selected slot again. Read each word once.
        let sample = unsafe { ptr::read_volatile(start.add(i)) };
        if sample == EMPTY {
            hw.uart.write_args(format_args!(
                "Keruba HD60 incomplete slot={idx} offset={}\n",
                i * 8
            ));
            return None;
        }
        frame.extend_from_slice(&sample.to_le_bytes());
    }
    hw.uart.write_args(format_args!(
        "Keruba HDMI frame slot={idx} I420 bytes={} file={}\n",
        format.bytes(),
        frame.len()
    ));
    Some(frame)
}

fn record(hw: &mut Hardware<'_>, base: usize) -> Result<(usize, hd60::Format), hd60::Error> {
    let uart = hw.uart;
    let mut card = hd60::Card::connect(hw, c5::BUS_BAR0)?;
    let m = card.lock()?;
    uart.write_args(format_args!(
        "Keruba HDMI {}x{}p{} {}\n",
        m.width,
        m.height,
        m.fps,
        if m.yuv { "YCbCr" } else { "RGB" }
    ));
    let format = card.prepare(m, base)?;
    Ok((card.grab(m)?, format))
}

/// # Safety
/// Exactly once after final MMU activation on the validated P2822 board.
/// The caller keeps the boot CPU as sole owner of the slot and BPMP.
pub(super) unsafe fn inspect(uart: &Uart, hz: u64) -> Option<Vec<u8>> {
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
    let mut hw = Hardware {
        bus,
        uart,
        endpoint,
    };
    // SAFETY: single boot claim. No device can yet access this area.
    let data = unsafe { (&raw mut RING.0).cast::<u64>() };
    for i in 0..hd60::DMA_BYTES / 8 {
        // SAFETY: writing the entire known, exclusive boot arena.
        unsafe { ptr::write(data.add(i), EMPTY) }
    }
    // SAFETY: no other aliases or writers.
    unsafe { cache(data, true) }
    let result = record(&mut hw, data.addr());
    match result {
        Ok((idx, format)) => {
            // SAFETY: grab stopped the worker and read back both BME bits
            // as clear. No CPU touches any line until invalidation completes.
            unsafe {
                cache(data, false);
                snapshot(&mut hw, data, idx, format)
            }
        }
        Err(error) => {
            let off = hw.endpoint.master(&mut hw.bus, false);
            uart.write_args(format_args!(
                "Keruba HDMI capture {error:?} DMA off {off:?}\n"
            ));
            None
        }
    }
}
