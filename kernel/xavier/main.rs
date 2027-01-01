//! Keruba's stand-alone AGX Xavier serial probe. CBoot hands off the CPU
//! directly. The resident SPE prints our TCU messages and PSCI resets us.
#![no_std]
#![no_main]
#![deny(unsafe_op_in_unsafe_fn)]

mod board;
#[cfg(storage)]
#[cfg_attr(not(disk_read), allow(dead_code))]
mod bpmp;
#[allow(dead_code)]
#[path = "../../crates/arch-aarch64/src/cpu.rs"]
mod cpu;
#[cfg(disk_read)]
mod disks;
#[cfg(disk_read)]
mod emmc;
#[cfg(disk_read)]
mod gpt;
#[cfg(storage)]
mod host;
#[cfg(disk_read)]
mod nvme;
#[cfg(disk_read)]
mod pcie;
#[cfg(storage)]
mod storage;
#[cfg(storage)]
mod storage_map;

use board::{Board, PL011, TX};
use core::arch::{asm, global_asm};
use core::ptr::{read_volatile, write_volatile};

global_asm!(include_str!("entry.S"));

unsafe extern "C" {
    fn reset_board() -> !;
}

fn registers() -> (u64, u64) {
    let (midr, frequency);
    // SAFETY: entry requires EL2. These system registers are read-only here.
    unsafe {
        asm!("mrs {}, midr_el1", "mrs {}, cntfrq_el0",
             out(reg) midr, out(reg) frequency, options(nomem, nostack, preserves_flags));
    }
    (midr, frequency)
}

fn counter() -> u64 {
    let now;
    // SAFETY: EL2 can sample the physical counter. Order it after prior work.
    unsafe {
        asm!("isb", "mrs {}, cntpct_el0", out(reg) now, options(nostack, preserves_flags));
    }
    now
}

struct Console {
    board: Board,
    timeout: u64,
}

impl Console {
    fn ready(&self) -> bool {
        const FULL: u32 = 1 << 31;
        let (status, mask) = match self.board {
            Board::Xavier => (TX, FULL),
            Board::Virt => (PL011 + 0x18, 1 << 5),
        };
        let start = counter();
        loop {
            // SAFETY: the firmware device tree and CPU were checked before
            // taking ownership. Only the boot CPU uses this aligned device word.
            if unsafe { read_volatile(status as *const u32) } & mask == 0 {
                return true;
            }
            if counter().wrapping_sub(start) >= self.timeout {
                return false;
            }
            core::hint::spin_loop();
        }
    }

    fn put(&self, byte: u8) -> Option<()> {
        if !self.ready() {
            return None;
        }
        let (addr, word) = match self.board {
            Board::Xavier => (TX, (1 << 31) | (1 << 24) | u32::from(byte)),
            Board::Virt => (PL011, u32::from(byte)),
        };
        cpu::full_barrier();
        // SAFETY: sole producer, aligned device register, checked empty above.
        unsafe {
            write_volatile(addr as *mut u32, word);
        }
        cpu::full_barrier();
        Some(())
    }

    fn text(&self, msg: &[u8]) -> Option<()> {
        for &byte in msg {
            if byte == b'\n' {
                self.put(b'\r')?;
            }
            self.put(byte)?;
        }
        Some(())
    }

    fn hex(&self, mut value: u64) -> Option<()> {
        self.text(b"0x")?;
        for _ in 0..16 {
            let digit = (value >> 60) as u8;
            self.put(if digit < 10 {
                b'0' + digit
            } else {
                b'a' + (digit - 10)
            })?;
            value <<= 4;
        }
        Some(())
    }

    fn banner(&self, base: usize, bytes: usize, midr: u64, hz: u64) -> Option<()> {
        self.text(b"\nKeruba / AArch64\n")?;
        self.text(match self.board {
            Board::Xavier => b"Jetson AGX Xavier / Tegra194 / TCU\n",
            Board::Virt => b"QEMU virt / PL011\n",
        })?;
        self.text(b"EL")?;
        self.put(b'0' + cpu::current_el() as u8)?;
        self.text(b"  MIDR ")?;
        self.hex(midr)?;
        self.text(b"  MPIDR ")?;
        self.hex(cpu::mpidr())?;
        self.text(b"\nImage ")?;
        self.hex(base as u64)?;
        self.text(b"  FDT bytes ")?;
        self.hex(bytes as u64)?;
        self.text(b"\nCounter Hz ")?;
        self.hex(hz)?;
        self.text(b"\nKeruba serial OK\n")
    }
}

// SAFETY: the arm64 boot protocol provides at x0 a readable, immutable,
// suitably aligned device tree with a truthful byte length. The content
// checks below are additional to, and cannot establish, that mapping.
unsafe fn handoff(ptr: *const u8) -> Option<(Board, usize)> {
    if ptr.is_null() || !(ptr as usize).is_multiple_of(8) {
        return None;
    }
    let header = unsafe { core::slice::from_raw_parts(ptr, 40) };
    let bytes = board::length(header)?;
    let fdt = unsafe { core::slice::from_raw_parts(ptr, bytes) };
    Some((board::identify(fdt)?, bytes))
}

#[unsafe(no_mangle)]
unsafe extern "C" fn xavier_boot(dtb: *const u8, base: usize) -> ! {
    // SAFETY: called once from entry.S with firmware x0 and the image address.
    let Some((board, bytes)) = (unsafe { handoff(dtb) }) else {
        cpu::park()
    };
    let (midr, hz) = registers();
    let expected = match board {
        Board::Xavier => (0x8008_0000, 0x4e00_0040),
        Board::Virt => (0x4008_0000, 0x4100_d080),
    };
    // Ignore variant, architecture and revision. Require implementer and part.
    if expected == (base, midr & 0xff00_fff0) && (1_000_000..=1_000_000_000).contains(&hz) {
        let console = Console {
            board,
            timeout: hz / 10,
        };
        let _ = console.banner(base, bytes, midr, hz);
        #[cfg(storage)]
        {
            // SAFETY: the complete device tree was admitted above.
            let fdt = unsafe { core::slice::from_raw_parts(dtb, bytes) };
            let _ = storage::run(&console, fdt, hz);
        }
        let _ = console.text(b"PSCI SYSTEM_RESET\n");
        let _ = console.ready();
        let start = counter();
        while counter().wrapping_sub(start) < hz {
            core::hint::spin_loop();
        }
    }
    // SAFETY: both recognized machine descriptions require PSCI via SMC.
    unsafe { reset_board() }
}

#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    cpu::park()
}
