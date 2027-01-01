//! Single-CPU EL1 runtime. Access physical devices only after checking the
//! board, then use the four EL1-only device pages above the user aperture.
use super::{PAGE, SCRATCH, counter_hz};
use arch_aarch64::cpu;
use core::{
    arch::asm,
    panic::PanicInfo,
    ptr::{read_volatile, write_volatile},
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
    // boot-CPU-owned device, via the appropriate mapping for this phase.
    unsafe { read_volatile(addr as *const u32) }
}

fn write(addr: usize, value: u32) {
    cpu::full_barrier();
    // SAFETY: same register and ownership requirements as read.
    unsafe { write_volatile(addr as *mut u32, value) };
    cpu::full_barrier();
}

/// Called exactly once, before enabling address translation. Firmware must
/// supply a readable immutable FDT. No allocation is possible at this point.
pub(super) unsafe fn preflight(dtb: usize) -> (Board, Boot<'static>, usize) {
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
    let Some((_, boot)) = xavier::parse(tree) else {
        uart.write_line("Keruba boot refused device tree or missing initrd");
        uart.sync();
        reset()
    };
    uart.sync();
    (board, boot, size)
}

/// Only CPU 0 calls this, with the four device pages installed and DAIF masked.
pub(super) unsafe fn claim(board: Board) -> (Uart, Tick) {
    let uart = Uart::mapped(board);
    uart.write_line("Keruba MMU on / 512 MiB / 1 CPU");
    let tick = Tick::claim();
    uart.write_line("Keruba GICv2 / physical timer PPI 30 acknowledged");
    (uart, tick)
}

/// The scheduler and the platform both restrict the profile to CPU 0.
pub(super) unsafe fn claim_secondary(_: usize) -> Result<Tick, ()> {
    Err(())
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
