//! Native graphics hardware. Only the boot CPU dispatcher submits work.
use super::{
    Uart,
    ports::{bpmp, host::Bus},
};
use keruba_linux::xavier::{storage_map, storage_window};

#[path = "../../../xavier/gv11b.rs"]
mod gv11b;

#[cfg(all(keruba_gv11b_gr, keruba_runtime, not(test)))]
pub(super) use gv11b::graphics::{STORAGE_BYTES, init_storage};
use gv11b::{
    arena::{Arena, FENCE_OFFSET, GP_GET_OFFSET, GP_PUT_OFFSET},
    submit::{Job, Memory},
};

// Identity-mapped, never lent to the frame allocator or any other device.
// Stay pinned through power-off. Only a fully checked, successful
// release allows preparation of a second job.
static mut DMA: Arena = Arena::ZERO;
struct Volatile(*mut Arena);

impl Memory for Volatile {
    fn progress(&self) -> [u32; 3] {
        [GP_GET_OFFSET, GP_PUT_OFFSET, FENCE_OFFSET].map(|offset| {
            // SAFETY: fixed, aligned fields within the coherent DMA allocation.
            unsafe { self.0.byte_add(offset).cast::<u32>().read_volatile() }
        })
    }
    fn publish(&mut self, put: u32) {
        // SAFETY: the CPU is the sole producer for this channel. All packet
        // and table writes are ordered before the store and the doorbell.
        unsafe {
            self.0
                .byte_add(GP_PUT_OFFSET)
                .cast::<u32>()
                .write_volatile(put)
        };
    }
}

/// Inspect the immutable graphics context package separately from CE2.
/// This does not start either graphics microcontroller.
#[cfg(keruba_gv11b_firmware)]
fn graphics_image(uart: &Uart) {
    use gv11b::netlist::{Netlist, PRODUCTION_FILENAME, Section};
    let bytes = include_bytes!(concat!(env!("KERUBA_GV11B_FIRMWARE"), "/NETD_img.bin"));
    match Netlist::parse(bytes) {
        Ok(net) => {
            let meta = net.metadata();
            let fw = net.firmware();
            let known = net
                .regions()
                .filter(|item| item.section().is_some())
                .count();
            let lists = [
                Section::SwBundleInit,
                Section::SwCtxLoad,
                Section::SwNonCtxLoad,
                Section::SwMethodInit,
            ]
            .map(|kind| net.section(kind).map_or(0, |r| r.bytes.len()));
            uart.write_args(format_args!(
                "Keruba GPU {PRODUCTION_FILENAME} bytes={} version={} major={} id={:#x} sections={}/{} sw_bytes={lists:?}\n",
                bytes.len(),meta.container_version,meta.major_version,meta.netlist_number,known,net.regions().len()));
            uart.write_args(format_args!(
                "Keruba GPU GR package FECS={}/{} GPCCS={}/{} instruction/data bytes\n",
                fw.fecs_instructions.len(),
                fw.fecs_data.len(),
                fw.gpccs_instructions.len(),
                fw.gpccs_data.len()
            ));
            // Parse one subcontext here. This validates the shape of each
            // graphics table without issuing any writes or assuming a VEID count.
            use gv11b::gr_tables::{self, RegisterTable};
            let summary = (|| -> Result<[usize; 4], gr_tables::Error> {
                Ok([
                    gr_tables::registers(&net, RegisterTable::NonContext)?.count(),
                    gr_tables::registers(&net, RegisterTable::Context)?.count(),
                    gr_tables::methods(&net)?.count(),
                    gr_tables::bundles(&net, 1)?.count(),
                ])
            })();
            uart.write_args(format_args!(
                "Keruba GPU GR preflight nonctx/ctx/method/bundle(1) ops={summary:?}\n"
            ));
        }
        Err(e) => uart.write_args(format_args!("Keruba GPU GR package unavailable {e:?}\n")),
    }
}

/// # Safety
/// The physical boot preflight has admitted the GPU resources. Only the
/// boot CPU uses the privileged Device mappings and the BPMP channel.
pub(super) unsafe fn probe(uart: &Uart, hz: u64) {
    #[cfg(keruba_gv11b_firmware)]
    graphics_image(uart);
    // SAFETY: first invocation after the physical FDT preflight.
    let _passed = unsafe { render(uart, hz, Output::Swatches) };
    #[cfg(any(feature = "xavier-hdmi-test", feature = "xavier-kms"))]
    READY.store(_passed, core::sync::atomic::Ordering::Release);
}

#[cfg(any(feature = "xavier-hdmi-test", feature = "xavier-kms"))]
static READY: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);

/// # Safety
/// The calibration driver owns a validated, saved CBoot surface on CPU 0.
/// It must retain ownership until the display test restores the original.
#[cfg(feature = "xavier-hdmi-test")]
pub(super) unsafe fn sunset() -> bool {
    if !READY.swap(false, core::sync::atomic::Ordering::Acquire) {
        return false;
    }
    let uart = super::runtime::display_uart();
    // SAFETY: the first power cycle released the device and DMA.
    unsafe { render(&uart, super::counter_hz(), Output::Sunset) }
}

#[cfg(feature = "xavier-kms")]
pub(super) fn claim() -> bool {
    READY.swap(false, core::sync::atomic::Ordering::Acquire)
}

#[cfg(any(feature = "xavier-kms", keruba_gv11b_gr))]
#[path = "gpu/queue.rs"]
mod queue;
#[cfg(any(feature = "xavier-kms", keruba_gv11b_gr))]
pub(super) use queue::Blitter;

#[derive(Clone, Copy)]
enum Output {
    Swatches,
    #[cfg(feature = "xavier-hdmi-test")]
    Sunset,
}

#[cfg(keruba_gv11b_gr)]
static GR_REVISION: core::sync::atomic::AtomicU16 = core::sync::atomic::AtomicU16::new(256);

#[cfg(keruba_gv11b_gr)]
pub(crate) fn render_revision() -> Option<u8> {
    GR_REVISION
        .load(core::sync::atomic::Ordering::Acquire)
        .try_into()
        .ok()
}

#[cfg(keruba_gv11b_gr)]
#[path = "gpu/render.rs"]
mod render;
#[cfg(keruba_gv11b_gr)]
pub(crate) use render::{Hardware, render_barrier, render_kind};

// Serial CPU0 dispatcher. KMS and GR currently share the same CE2
// arena and power domain. Acquire before touching either DMA allocation.
#[cfg(keruba_gv11b_gr)]
static IN_USE: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);

#[cfg(keruba_gv11b_gr)]
struct Lease;

#[cfg(keruba_gv11b_gr)]
impl Lease {
    fn acquire() -> Option<Self> {
        if IN_USE.swap(true, core::sync::atomic::Ordering::AcqRel) {
            None
        } else {
            Some(Self)
        }
    }
}

#[cfg(keruba_gv11b_gr)]
impl Drop for Lease {
    fn drop(&mut self) {
        IN_USE.store(false, core::sync::atomic::Ordering::Release);
    }
}

fn fence_seed() -> u32 {
    let cycles: u64;
    // SAFETY: read the architectural counter for a per-boot semaphore value.
    unsafe { core::arch::asm!("mrs {}, cntpct_el0", out(reg) cycles, options(nostack, nomem)) };
    (cycles as u32 ^ 0x4b45_5255) | 1
}

unsafe fn render(uart: &Uart, hz: u64, output: Output) -> bool {
    let display = !matches!(output, Output::Swatches);
    use gv11b::Event;
    // SAFETY: the board, Device mappings and ownership are checked above.
    let mut bus = unsafe { Bus::new(hz, |pa| storage_window::alias(pa).expect("GPU register")) };
    let mut channel = match bpmp::Channel::open(&mut bus) {
        Ok(fw) => fw,
        Err(error) => {
            uart.write_args(format_args!("Keruba GPU BPMP {error:?}\n"));
            return false;
        }
    };
    let ptr = &raw mut DMA;
    let token = fence_seed();
    let Some(dma) = u32::try_from(ptr.addr()).ok().and_then(|base| {
        // SAFETY: the GPU no longer owns the arena. No reference lives
        // past preparation. The adapter uses raw volatile words during DMA.
        unsafe { (*ptr).prepare(base, token) }
    }) else {
        uart.write_line("Keruba GPU could not stage coherent arena");
        return false;
    };
    // SAFETY: the arena is still CPU-owned. The only external target is
    // the admitted, saved, privileged boot surface. Upload pages are pinned.
    let arena = unsafe { &mut *ptr };
    match output {
        #[cfg(feature = "xavier-hdmi-test")]
        Output::Sunset => {
            use keruba_linux::xavier::loopback::{BASE, sunset};
            let mut rectangles = 0;
            let Some(words) = arena.display(dma, BASE as u32, |batch| {
                rectangles = sunset::draw(|[x, y, w, h], c| batch.fill(x, y, w, h, c))?;
                Some(())
            }) else {
                uart.write_line("Keruba GPU rejected display batch");
                return false;
            };
            uart.write_args(format_args!(
                "Keruba GPU surface=1920x1080 fills={rectangles} words={words}\n"
            ));
        }
        Output::Swatches => {
            let Some(words) = arena.swatches(dma) else {
                uart.write_line("Keruba GPU could not attach test surface");
                return false;
            };
            uart.write_args(format_args!(
                "Keruba GPU surface=32x32 fills=2 words={words}\n"
            ));
        }
    }
    #[cfg(keruba_gv11b_gr)]
    let mut gr_passed = false;
    let mut powered_down = false;
    let mut memory = Volatile(ptr);
    let mut job = Job {
        inventory: !display,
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
            #[cfg(keruba_gv11b_gr)]
            Event::Graphics(name, values) => uart.write_args(format_args!("Keruba GPU GR {name}={values:x?}\n")),
            #[cfg(keruba_gv11b_gr)]
            Event::GraphicsResult(result) => {
                gr_passed = result.is_ok();
                uart.write_args(format_args!("Keruba GPU GR management={result:?}\n"));
            }
            Event::Reservation(bounds) => {
                uart.write_args(format_args!("Keruba GPU firmware WPR1={bounds:x?} R32_bytes={:?}\n",
                   bounds.and_then(|r| r.usable_bytes())));
            }
            Event::Dma(index) => uart.write_args(format_args!("Keruba GPU CE2 served by PBDMA{index}\n")),
            Event::Arena(a, token) => uart.write_args(format_args!(
                "Keruba GPU DMA {a:x?} token={token:#010x}\n")),
            Event::Bar(value) => uart.write_args(format_args!("Keruba GPU BAR2={value:#010x}\n")),
            Event::Queue(stage, status) => uart.write_args(format_args!(
                "Keruba GPU {stage} {status:x?}\n")),
            Event::Progress([get, put, fence]) => uart.write_args(format_args!(
                "Keruba GPU GET={get} PUT={put} fence={fence:#010x}\n")),
            Event::Released(s) => {
                powered_down = !s.powered;
                uart.write_args(format_args!("Keruba GPU released {s:?}\n"));
            }
        }
        uart.sync();
    });
    let passed = match result {
        Ok(word) => {
            // SAFETY: the channel was preempted, withdrawn and unbound.
            // BAR2 and the owned power domain have both been released.
            let (valid, colors) =
                unsafe { ((*ptr).verify(token), display || (*ptr).check_swatches()) };
            if !display {
                uart.write_args(format_args!(
                    "Keruba GPU CE2 checked_pixels=1024 colors_and_border={colors}\n"
                ));
            }
            {
                uart.write_args(format_args!(
                    "Keruba GPU CE2 copy=64 token={token:#010x} data_and_guards={valid}\n"
                ));
                uart.write_args(format_args!(
                    "Keruba GPU GV11B chipset=0x15b revision={:#04x}\n",
                    word & 255
                ));
            }
            #[cfg(keruba_gv11b_gr)]
            if gr_passed && powered_down && colors && valid && !display {
                GR_REVISION.store((word & 255) as u16, core::sync::atomic::Ordering::Release);
            }
            colors && valid
        }
        Err(error) => {
            uart.write_args(format_args!("Keruba GPU stopped {error:?}\n"));
            false
        }
    };
    uart.sync();
    if display && !powered_down {
        // With uncertain DMA ownership, never race a CPU restore.
        uart.write_line("Keruba GPU uncertain power state, resetting");
        uart.sync();
        super::poweroff();
    }
    passed
}
