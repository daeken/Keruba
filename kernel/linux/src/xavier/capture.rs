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

/// # Safety
/// Exactly once after final MMU activation on the validated P2822 board.
/// The caller keeps the boot CPU as sole owner of the slot and BPMP.
pub(super) unsafe fn inspect(uart: &Uart, hz: u64) {
    uart.write_line("Keruba PCIe C5 starting");
    // SAFETY: preflight admits this controller's layout and CPU 0 owns it.
    let mut bus = unsafe { Bus::new(hz, |pa| storage_window::alias(pa).expect("C5 register")) };
    let mut fw = match Channel::open(&mut bus) {
        Ok(channel) => channel,
        Err(e) => {
            uart.write_args(format_args!("Keruba C5 BPMP {e:?}\n"));
            return;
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
            return;
        }
    };
    uart.write_line("Keruba PCIe C5 Gen1 x1 Elgato HD60 Pro");
    let mut hw = Hardware { bus, uart };
    let input: Result<hd60::Mode, _> =
        hd60::Card::connect(&mut hw, c5::BUS_BAR0).and_then(|mut card| card.lock());
    match input {
        Ok(m) => uart.write_args(format_args!(
            "Keruba HDMI {}x{}p{} {}\n",
            m.width,
            m.height,
            m.fps,
            if m.yuv { "YCbCr" } else { "RGB" }
        )),
        Err(e) => uart.write_args(format_args!("Keruba HDMI receiver {e:?}\n")),
    }
    uart.write_args(format_args!(
        "Keruba PCIe C5 DMA off {:?}\n",
        endpoint.master(&mut hw.bus, false)
    ));
}
