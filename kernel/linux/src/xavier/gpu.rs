//! Native graphics hardware bring-up, confined to CPU 0 at boot.
use super::{
    Uart,
    ports::{bpmp, host::Bus},
};
use keruba_linux::xavier::{storage_map, storage_window};

#[path = "../../../xavier/gv11b.rs"]
mod gv11b;

use gv11b::{
    arena::{Arena, FENCE_OFFSET, GP_GET_OFFSET, GP_PUT_OFFSET},
    submit::{Job, Memory},
};

// Identity-mapped, never lent to the frame allocator or any other device.
// Stay pinned through power-off, including all timeout paths.
static mut DMA: Arena = Arena::ZERO;
struct Volatile(*mut Arena);

impl Memory for Volatile {
    fn progress(&self) -> [u32; 3] {
        [GP_GET_OFFSET, GP_PUT_OFFSET, FENCE_OFFSET].map(|offset| {
            // SAFETY: fixed, aligned fields within the coherent DMA allocation.
            unsafe { self.0.byte_add(offset).cast::<u32>().read_volatile() }
        })
    }
    fn publish_one(&mut self) {
        // SAFETY: the CPU is the sole producer for this channel. All packet
        // and table writes are ordered before the store and the doorbell.
        unsafe {
            self.0
                .byte_add(GP_PUT_OFFSET)
                .cast::<u32>()
                .write_volatile(1)
        };
    }
}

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
    let ptr = &raw mut DMA;
    let cycles: u64;
    // SAFETY: read the architectural counter for a per-boot semaphore value.
    unsafe { core::arch::asm!("mrs {}, cntpct_el0", out(reg) cycles, options(nostack, nomem)) };
    let token = (cycles as u32 ^ 0x4b45_5255) | 1;
    let Some(dma) = u32::try_from(ptr.addr()).ok().and_then(|base| {
        // SAFETY: the GPU has never received the arena. No reference lives
        // past preparation. The adapter uses raw volatile words during DMA.
        unsafe { (*ptr).prepare(base, token) }
    }) else {
        uart.write_line("Keruba GPU could not stage coherent arena");
        return;
    };
    // SAFETY: the arena is still CPU-owned and the target lies inside it.
    let Some(words) = (unsafe { (*ptr).swatches(dma) }) else {
        uart.write_line("Keruba GPU could not attach test surface");
        return;
    };
    uart.write_args(format_args!(
        "Keruba GPU surface=32x32 fills=2 words={words}\n"
    ));
    let mut memory = Volatile(ptr);
    let mut job = Job {
        dma,
        token,
        memory: &mut memory,
    };
    let result = gv11b::execute(&mut bus, &mut channel, &mut job, |event| {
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
            Event::Arena(a, token) => uart.write_args(format_args!(
                "Keruba GPU DMA {a:x?} token={token:#010x}\n")),
            Event::Bar(value) => uart.write_args(format_args!("Keruba GPU BAR2={value:#010x}\n")),
            Event::Queue(stage, status) => uart.write_args(format_args!(
                "Keruba GPU {stage} {status:x?}\n")),
            Event::Progress([get, put, fence]) => uart.write_args(format_args!(
                "Keruba GPU GET={get} PUT={put} fence={fence:#010x}\n")),
            Event::Released(s) => uart.write_args(format_args!("Keruba GPU released {s:?}\n")),
        }
        uart.sync();
    });
    match result {
        Ok(word) => {
            // SAFETY: the channel was preempted, withdrawn and unbound.
            // BAR2 and the owned power domain have both been released.
            let (valid, colors) = unsafe { ((*ptr).verify(token), (*ptr).check_swatches()) };
            uart.write_args(format_args!(
                "Keruba GPU CE2 checked_pixels=1024 colors_and_border={colors}\n"
            ));
            uart.write_args(format_args!(
                "Keruba GPU CE2 copy=64 token={token:#010x} data_and_guards={valid}\n"
            ));
            uart.write_args(format_args!(
                "Keruba GPU GV11B chipset=0x15b revision={:#04x}\n",
                word & 255
            ));
        }
        Err(error) => uart.write_args(format_args!("Keruba GPU stopped {error:?}\n")),
    }
    uart.sync();
}
