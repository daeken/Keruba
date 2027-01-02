//! Native graphics hardware bring-up, confined to CPU 0 at boot.
use super::{
    Uart,
    ports::{bpmp, host::Bus},
};
use keruba_linux::xavier::{storage_map, storage_window};

#[path = "../../../xavier/gv11b.rs"]
mod gv11b;

/// # Safety
/// The physical boot preflight has admitted the GPU resources. Only the
/// boot CPU uses the privileged Device mappings and the BPMP channel.
pub(super) unsafe fn probe(uart: &Uart, hz: u64) {
    use gv11b::Event;
    // SAFETY: the board, Device mappings and ownership are checked above.
    let mut bus = unsafe { Bus::new(hz, |pa| storage_window::alias(pa).expect("GPU register")) };
    let mut channel = match bpmp::Channel::open(&mut bus) {
        Ok(fw) => fw,
        Err(error) => {
            uart.write_args(format_args!("Keruba GPU BPMP {error:?}\n"));
            return;
        }
    };
    let result = gv11b::identify(&mut bus, &mut channel, |event| {
        match event {
            Event::Initial(s) => uart.write_args(format_args!("Keruba GPU initial {s:?}\n")),
            Event::Power(pg) => uart.write_args(format_args!("Keruba GPU PG27={pg}\n")),
            Event::Clock(id, hz) => {
                uart.write_args(format_args!("Keruba GPU clock={id} hz={hz}\n"))
            }
            Event::Boot(word) => uart.write_args(format_args!("Keruba GPU BOOT0={word:#010x}\n")),
            Event::Top(enable, [gpc, tpc, fbp, ce]) => uart.write_args(format_args!(
                "Keruba GPU MC={enable:#010x} TOP gpc={gpc} tpc/gpc={tpc} fbp={fbp} ce={ce}\n"
            )),
            Event::Record(i, value) => uart.write_args(format_args!("Keruba GPU TOP[{i}]={value:#010x}\n")),
            Event::Pbdma(map) => uart.write_args(format_args!("Keruba GPU PBDMA={map:x?}\n")),
            Event::Engine(e) => uart.write_args(format_args!(
                "Keruba GPU kind={:#x} instance={} engine={} runlist={} intr={} reset={} base={:#x} fault={:?}\n",
                e.kind, e.instance, e.id, e.runlist, e.intr, e.reset, e.base, e.fault
            )),
            Event::Route(r) => uart.write_args(format_args!(
                "Keruba GPU GR runlist={} async CE{} runlist={}\n",
                r.graphics.runlist, r.copy.instance, r.copy.runlist
            )),
            Event::Register(offset, value) => uart.write_args(format_args!("Keruba GPU reg[{offset:#08x}]={value:#010x}\n")),
            Event::Dma(index) => uart.write_args(format_args!("Keruba GPU CE2 served by PBDMA{index}\n")),
            Event::Released(s) => uart.write_args(format_args!("Keruba GPU released {s:?}\n")),
        }
        uart.sync();
    });
    match result {
        Ok(word) => uart.write_args(format_args!(
            "Keruba GPU GV11B chipset=0x15b revision={:#04x}\n",
            word & 255
        )),
        Err(error) => uart.write_args(format_args!("Keruba GPU stopped {error:?}\n")),
    }
    uart.sync();
}
