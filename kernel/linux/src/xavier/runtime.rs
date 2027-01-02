//! Tegra194 EL1 runtime. Access physical devices only after checking the
//! board, then use the four EL1-only device pages above the user aperture.
use super::{PAGE, SCRATCH, counter_hz};
use arch_aarch64::cpu;
use core::{
    arch::asm,
    panic::PanicInfo,
    ptr::{read_volatile, write_volatile},
    sync::atomic::{
        AtomicU64, AtomicUsize,
        Ordering::{Acquire, Release},
    },
};
use keruba_linux::{
    fdt::Boot,
    xavier::{self, Board, layout},
};

#[path = "console.rs"]
mod console;
#[path = "timer.rs"]
mod timer;
pub use console::Uart;
pub use timer::Tick;

const TX: usize = SCRATCH + PAGE;
const RX: usize = SCRATCH + 2 * PAGE;
const GICD: usize = SCRATCH + 3 * PAGE;
const GICC: usize = SCRATCH + 4 * PAGE;

#[cfg(any(feature = "xavier-ethernet", feature = "xavier-root"))]
pub(super) fn driver_log(message: core::fmt::Arguments<'_>) {
    Uart::mapped(Board::Xavier).write_args(message);
}

#[cfg(all(feature = "xavier-hdmi-test", feature = "xavier-gpu"))]
pub(super) fn display_uart() -> Uart {
    Uart::mapped(Board::Xavier)
}

fn counter() -> u64 {
    let value;
    // SAFETY: the EL2 handoff granted access to the physical counter.
    unsafe {
        asm!("isb", "mrs {}, cntpct_el0", out(reg) value, options(nostack, preserves_flags));
    }
    value
}

fn part() -> u64 {
    let id;
    // SAFETY: VPIDR_EL2 mirrors the hardware MIDR after the handoff.
    unsafe { asm!("mrs {}, midr_el1", out(reg) id, options(nomem, nostack, preserves_flags)) };
    id
}

fn read(addr: usize) -> u32 {
    // SAFETY: private callers pass only aligned registers of a validated,
    // device, via the appropriate mapping for this CPU and phase.
    unsafe { read_volatile(addr as *const u32) }
}

fn write(addr: usize, value: u32) {
    cpu::full_barrier();
    // SAFETY: same register and ownership requirements as read.
    unsafe { write_volatile(addr as *mut u32, value) };
    cpu::full_barrier();
}

pub(super) struct Handoff {
    pub(super) board: Board,
    pub(super) boot: Boot<'static>,
    #[cfg(feature = "xavier-ethernet")]
    pub(super) rng1_available: bool,
    #[cfg(feature = "xavier-capture")]
    pub(super) capture_available: bool,
    #[cfg(feature = "xavier-ethernet")]
    pub(super) ethernet_mac: Option<[u8; 6]>,
    #[cfg(feature = "xavier-storage")]
    pub(super) clocks: xavier::Clocks,
    pub(super) size: usize,
    pub(super) cpus: usize,
    #[cfg(keruba_runtime)]
    pub(super) map: xavier::MemoryMap,
    #[cfg(all(keruba_runtime, keruba_gv11b_gr, not(test)))]
    pub(super) gr_dma: Option<core::ops::Range<usize>>,
}

/// Called exactly once, before enabling address translation. Firmware must
/// supply a readable immutable FDT. No allocation is possible at this point.
pub(super) unsafe fn preflight(dtb: usize) -> Handoff {
    if layout::dtb_range(dtb, 40).is_err() {
        cpu::park()
    }
    // SAFETY: the header is in the loader window, aligned, readable by contract.
    let size = unsafe { read_volatile((dtb + 4) as *const u32) }.to_be() as usize;
    if layout::dtb_range(dtb, size).is_err() {
        cpu::park()
    }
    // SAFETY: the loader owns the entire interval. It stays identity mapped
    // and read-only after translation, outside both the frame bank and BSS.
    let tree = unsafe { core::slice::from_raw_parts(dtb as *const u8, size) };
    let Some(board) = xavier::identify(tree) else {
        cpu::park()
    };
    if !board.accepts(part()) || !(1_000_000..=1_000_000_000).contains(&counter_hz()) {
        cpu::park()
    }
    let uart = Uart::early(board);
    uart.write_line("");
    uart.write_line(match board {
        Board::Xavier => "Keruba / Jetson AGX Xavier / Tegra194",
        Board::Virt => "Keruba / QEMU virt / Xavier layout",
    });
    uart.write_args(format_args!(
        "Keruba EL2 -> EL1  MIDR {:#x}  counter {} Hz\n",
        part(),
        counter_hz()
    ));
    #[cfg(feature = "xavier-storage")]
    if board == Board::Xavier && !xavier::storage_map::available(tree) {
        uart.write_line("Keruba boot refused unexpected storage layout");
        uart.sync();
        reset()
    }
    #[cfg(feature = "xavier-gpu")]
    if board == Board::Xavier && !xavier::storage_map::gpu::valid(tree) {
        uart.write_line("Keruba boot refused unexpected GV11B resources");
        uart.sync();
        reset()
    }
    #[cfg(keruba_runtime)]
    let Some((_, boot, cpus, map)) =
        xavier::parse_memory(tree, (&raw const super::__image_end) as usize, dtb)
    else {
        uart.write_line("Keruba boot refused firmware memory map");
        uart.sync();
        reset()
    };
    #[cfg(not(keruba_runtime))]
    let Some((_, boot, cpus)) = xavier::parse(tree) else {
        uart.write_line("Keruba boot refused device tree or missing initrd");
        uart.sync();
        reset()
    };
    #[cfg(any(feature = "xavier-hdmi-test", feature = "xavier-kms"))]
    if board == Board::Xavier && !xavier::loopback::admitted(tree, boot.bootargs, &map) {
        uart.write_line("Keruba display refused unexpected CBoot framebuffer");
        uart.sync();
        reset()
    }
    #[cfg(all(keruba_runtime, keruba_gv11b_gr, not(test)))]
    let (map, gr_dma) = {
        let mut map = map;
        let gr_dma = if board == Board::Xavier {
            let Some(region) = map.reserve_gr_dma(super::gpu::STORAGE_BYTES) else {
                uart.write_line("Keruba boot refused unavailable GR DMA storage");
                uart.sync();
                reset()
            };
            Some(region)
        } else {
            None
        };
        (map, gr_dma)
    };
    uart.sync();
    Handoff {
        board,
        boot,
        #[cfg(feature = "xavier-ethernet")]
        rng1_available: board == Board::Xavier && xavier::storage_map::rng1::available(tree),
        #[cfg(feature = "xavier-capture")]
        capture_available: board == Board::Xavier && xavier::storage_map::c5::valid(tree),
        #[cfg(feature = "xavier-storage")]
        clocks: xavier::Clocks::admit(board, tree),
        #[cfg(feature = "xavier-ethernet")]
        ethernet_mac: if board == Board::Xavier && xavier::storage_map::ethernet::available(tree) {
            xavier::ethernet_mac(tree)
        } else {
            None
        },
        size,
        cpus,
        #[cfg(keruba_runtime)]
        map,
        #[cfg(all(keruba_runtime, keruba_gv11b_gr, not(test)))]
        gr_dma,
    }
}

/// Only CPU 0 calls this, with the four device pages installed and DAIF masked.
pub(super) unsafe fn claim(board: Board) -> (Uart, Tick) {
    let uart = Uart::mapped(board);
    #[cfg(not(keruba_runtime))]
    uart.write_line("Keruba MMU on / 512 MiB / boot CPU");
    #[cfg(keruba_runtime)]
    uart.write_line("Keruba MMU on / 40-bit PA / boot CPU");
    FREQUENCY.store(counter_hz(), Release);
    let tick = Tick::claim(true);
    record(0);
    uart.write_line("Keruba GICv2 / physical timer PPI 30 acknowledged");
    (uart, tick)
}

static FREQUENCY: AtomicU64 = AtomicU64::new(0);
// The recorded affinity plus one distinguishes CPU 0 from an empty slot.
const _: () = assert!(xavier::MAX_CPUS == crate::memory::MAX_CPUS);
static ONLINE: [AtomicUsize; xavier::MAX_CPUS] = [const { AtomicUsize::new(0) }; xavier::MAX_CPUS];

pub(super) fn logical_id() -> usize {
    let id;
    // SAFETY: both entry paths set this kernel-only register before VBAR.
    unsafe { asm!("mrs {}, tpidr_el1", out(reg) id, options(nomem, nostack)) };
    id
}

pub(super) fn board() -> Board {
    if Board::Xavier.accepts(part()) {
        Board::Xavier
    } else {
        assert!(Board::Virt.accepts(part()));
        Board::Virt
    }
}

fn observed(cpu: usize) -> usize {
    assert_eq!(cpu, logical_id());
    let affinity = (cpu::mpidr() as usize) & 0x00ff_00ff_ffff;
    assert_eq!(board().affinity(cpu), Some(affinity));
    affinity
}

fn record(cpu: usize) {
    ONLINE[cpu].store(observed(cpu) + 1, Release);
}

/// The initiator owns the object or has not yet given a worker access.
/// Clean the initial translation tables and boot mailbox to the PoC.
/// Ordinary post-startup exchanges use coherent Normal shareable memory.
pub(super) fn publish_boot<T>(object: &T) {
    let ctr: usize;
    // SAFETY: each operand names a live part of this object's kernel mapping.
    unsafe {
        asm!("mrs {}, ctr_el0", out(reg) ctr, options(nomem, nostack));
        let line = 4 << ((ctr >> 16) & 15);
        let start = core::ptr::from_ref(object).addr();
        let end = start + core::mem::size_of::<T>();
        let mut addr = start;
        while addr < end {
            asm!("dc cvac, {}", in(reg) addr, options(nostack));
            addr = (addr & !(line - 1)) + line;
        }
        asm!("dsb sy", options(nostack));
    }
}

/// Called by CPU 0 once per FDT-admitted core, after publishing its root.
/// This requests a physical CPU. The caller must still wait for ONLINE.
pub(super) unsafe fn cpu_on(logical: usize, entry: usize) -> Result<(), i32> {
    assert!((1..xavier::MAX_CPUS).contains(&logical));
    let affinity = board().affinity(logical).unwrap();
    let context = (affinity << 8) | logical;
    let status: u64;
    // SAFETY: the validated PSCI 1.0 SMC interface accepts CPU_ON64.
    // The identity mapped secondary entry checks the context before use.
    unsafe {
        asm!("dsb sy", "smc #0",
             inout("x0") 0xc400_0003u64 => status,
             in("x1") affinity, in("x2") entry, in("x3") context,
             clobber_abi("C"), options(nostack));
    }
    if status == 0 {
        Ok(())
    } else {
        Err(status as i32)
    }
}

/// Only after entry validation and installation of the worker's MMU.
pub(super) unsafe fn claim_secondary(cpu: usize) -> Result<Tick, ()> {
    if !(1..xavier::MAX_CPUS).contains(&cpu) || counter_hz() != FREQUENCY.load(Acquire) {
        return Err(());
    }
    let tick = Tick::claim(false);
    record(cpu);
    Ok(tick)
}

impl Uart {
    pub fn report_online(&self, count: usize) {
        if count == 1 {
            return;
        }
        for (cpu, slot) in ONLINE.iter().enumerate().take(count) {
            let affinity = slot.load(Acquire).checked_sub(1).expect("missing CPU");
            assert_eq!(board().affinity(cpu), Some(affinity));
            self.write_args(format_args!(
                "Keruba CPU {cpu} affinity={affinity:#x} timer=30\n"
            ));
        }
    }
}

pub(super) fn fatal(info: &PanicInfo<'_>) -> ! {
    let ctl: usize;
    // SAFETY: synchronous terminal exception on the only CPU. Preflight
    // already checked the device identity before activating these tables.
    unsafe { asm!("mrs {}, sctlr_el1", out(reg) ctl, options(nostack)) };
    let board = if Board::Xavier.accepts(part()) {
        Board::Xavier
    } else {
        Board::Virt
    };
    let uart = if ctl & 1 == 0 {
        Uart::early(board)
    } else {
        Uart::mapped(board)
    };
    uart.write_args(format_args!("\nKeruba fatal {info}\n"));
    uart.sync();
    reset()
}

pub(super) fn reset() -> ! {
    // Allow the firmware console a short interval to drain the last bytes.
    let now = counter();
    while counter().wrapping_sub(now) < counter_hz() / 50 {
        core::hint::spin_loop();
    }
    cpu::full_barrier();
    // SAFETY: both accepted FDTs advertise PSCI 1.0 with the SMC conduit.
    // A successful SYSTEM_RESET cannot return.
    unsafe {
        asm!("smc #0", in("x0") 0x8400_0009u64,
            in("x1") 0u64, in("x2") 0u64, in("x3") 0u64, clobber_abi("C"), options(nostack));
    }
    cpu::park()
}

/// Complete the data side of instruction publication before the temporary
/// alias disappears. sync_code() invalidates the I-cache after withdrawal.
pub(super) fn clean_code(page: &[u8; PAGE]) {
    let ctr: usize;
    // SAFETY: CTR_EL0 is available to EL1. The entire page is still mapped
    // Normal memory and owned exclusively by the frame service.
    unsafe {
        asm!("mrs {}, ctr_el0", out(reg) ctr, options(nomem, nostack));
        let line = 4 << ((ctr >> 16) & 15);
        for offset in (0..PAGE).step_by(line) {
            asm!("dc cvau, {}", in(reg) page.as_ptr().add(offset), options(nostack));
        }
        asm!("dsb ish", options(nostack));
    }
}
