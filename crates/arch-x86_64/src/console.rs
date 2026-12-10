//! 16550-compatible COM1 console on QEMU `pc-q35`, as a *capability*.
//!
//! # Shape of the API
//!
//! [`Uart`] is a handle to the single COM1 instance the probe touches. It is
//! obtained exactly once by the boot trampoline
//! (`crate::boot::keruba_arch_entry`) and handed to the composition crate as an
//! argument. There is no global console object and no module-level `write()`:
//! composition code that was not given a `Uart` cannot write to the port, and
//! `Uart::claim` is `pub(crate)` so it cannot manufacture one either.
//!
//! The one exception is the panic path, which cannot receive arguments; it is
//! isolated in [`crate::emergency`] and documented there.
//!
//! # Hardware contract
//!
//! * Instance: COM1, the 16550-compatible UART QEMU's `pc-q35` puts at I/O port
//!   `0x3f8` (IRQ 4, never enabled). This is **port I/O**, not MMIO: x86-64 has
//!   a separate 16-bit I/O address space reached with `in`/`out`. The probe's
//!   C7 position is that a fixed bootstrap device may be touched privately; port
//!   I/O is a third address class (neither RAM nor MMIO) and this crate is its
//!   only user. No general port authority is exposed.
//! * Register map: 16550 datasheet offsets from the base port (see the
//!   constants below). Programming is 115200 8N1, FIFOs enabled and cleared,
//!   all interrupt sources masked, modem control lines asserted.
//! * Port I/O is not a memory access, so enabling paging in `boot.s` does not
//!   constrain it, and no cache attribute applies to it (the pinned QEMU
//!   machine models no caches at all). Each `in`/`out` block below is declared
//!   without `nomem` or `pure`, so the compiler models it as reading and
//!   writing arbitrary memory and cannot move other memory accesses or
//!   side-effecting work across it. That is a compiler-ordering property only,
//!   not a promise about what the device does with the bytes.
//! * [`Uart::sync`] waits (bounded) for the transmitter to report empty and
//!   orders the writes before it; it is **not** proof that the bits left the
//!   wire. See the note on that method.
//!
//! # Failure containment
//!
//! A polled UART can wedge. Every wait here is bounded: after
//! [`TX_SPIN_LIMIT`] iterations the byte is dropped instead of spinning forever,
//! so a broken console cannot deadlock the boot path or the panic path.

use core::arch::asm;
use core::fmt;

/// COM1 base I/O port on the pinned QEMU machine.
const COM1_BASE: u16 = 0x3f8;

// 16550 register offsets, valid when `LCR.DLAB == 0` unless noted.
const DATA: u16 = 0; // RBR (read) / THR (write)
const IER: u16 = 1; // interrupt enable (DLL when DLAB=1)
const FCR: u16 = 2; // FIFO control (write-only)
const LCR: u16 = 3; // line control
const MCR: u16 = 4; // modem control
const LSR: u16 = 5; // line status
const SCR: u16 = 7; // scratch

/// `LCR.DLAB`: divisor latch access.
const LCR_DLAB: u8 = 1 << 7;
/// `LCR`: 8 data bits, no parity, one stop bit, DLAB clear.
const LCR_8N1: u8 = 0x03;
/// `FCR`: enable FIFOs, clear receive and transmit FIFOs.
const FCR_ENABLE_CLEAR: u8 = 0x07;
/// `MCR`: DTR | RTS.
const MCR_DTR_RTS: u8 = 0x03;
/// Divisor for 115200 baud from the traditional 1.8432 MHz reference clock.
const DIVISOR_115200: u16 = 1;

/// `LSR.THRE` (bit 5): transmit holding register empty.
const LSR_THRE: u8 = 1 << 5;
/// `LSR.TEMT` (bit 6): transmitter empty (holding and shift registers).
const LSR_TEMT: u8 = 1 << 6;

/// Upper bound on status-register spin iterations per byte (see module docs).
pub const TX_SPIN_LIMIT: u32 = 1_000_000;

/// Handle to the one programmed COM1 instance.
///
/// `#[repr(C)]` and a single `u16` so it can cross the `extern "C"` boundary
/// between the boot trampoline and the composition entry point; the field is
/// private so the only way to obtain a handle is through this module.
#[repr(C)]
pub struct Uart {
    base: u16,
}

impl Uart {
    /// Take and program the serial device. Called once, by the boot trampoline.
    ///
    /// The handle is only ever handed out already programmed, so composition
    /// code cannot observe the reset state. QEMU's model happens to work from
    /// its reset state, but the sequence is written down rather than assumed.
    pub(crate) fn claim() -> Uart {
        let uart = Uart { base: COM1_BASE };
        uart.program();
        uart
    }

    /// Re-claim the same device for the panic path *without* reprogramming, so
    /// bytes already written are not discarded by a FIFO reset.
    ///
    /// See [`crate::emergency`] for why this is sound; it is not part of the
    /// normal capability flow.
    pub(crate) fn reclaim_for_emergency() -> Uart {
        Uart { base: COM1_BASE }
    }

    /// 8N1, FIFOs enabled, all interrupt sources masked. Idempotent.
    fn program(&self) {
        self.write_reg(IER, 0x00);
        self.write_reg(LCR, LCR_DLAB);
        self.out_port(self.base, DIVISOR_115200 as u8); // DLL
        self.out_port(self.base + 1, (DIVISOR_115200 >> 8) as u8); // DLM
        self.write_reg(LCR, LCR_8N1);
        self.write_reg(FCR, FCR_ENABLE_CLEAR);
        self.write_reg(MCR, MCR_DTR_RTS);
        self.write_reg(SCR, 0x00);
    }

    fn write_reg(&self, offset: u16, value: u8) {
        self.out_port(self.base + offset, value);
    }

    fn read_reg(&self, offset: u16) -> u8 {
        self.in_port(self.base + offset)
    }

    /// One byte out. `dx` addresses the I/O space, not memory.
    ///
    /// SAFETY: the caller passes a COM1 register offset. `out` to an unclaimed
    /// or absent port is harmless on x86-64: it writes nowhere. The block is
    /// deliberately not `nomem` so the compiler keeps port accesses ordered with
    /// respect to each other and to memory.
    fn out_port(&self, port: u16, value: u8) {
        // SAFETY: see the method docs; port I/O is unprivileged here only
        // because this is ring 0 on the pinned machine.
        unsafe {
            asm!("out dx, al", in("dx") port, in("al") value,
                 options(nostack, preserves_flags));
        }
    }

    /// One byte in from an I/O port.
    fn in_port(&self, port: u16) -> u8 {
        let value: u8;
        // SAFETY: a status-register read at a COM1 offset; `in` from an absent
        // port reads 0xff on x86-64 and cannot fault.
        unsafe {
            asm!("in al, dx", in("dx") port, out("al") value,
                 options(nostack, preserves_flags));
        }
        value
    }

    /// Wait (bounded) for `LSR.THRE`, then push one byte into the FIFO.
    fn write_byte(&self, byte: u8) {
        let mut spins = 0;
        while self.read_reg(LSR) & LSR_THRE == 0 {
            spins += 1;
            if spins >= TX_SPIN_LIMIT {
                // Console hardware is wedged; dropping the byte beats hanging.
                return;
            }
            core::hint::spin_loop();
        }
        self.write_reg(DATA, byte);
    }

    /// Write UTF-8 text as its raw bytes.
    pub fn write_text(&self, text: &str) {
        for byte in text.bytes() {
            self.write_byte(byte);
        }
    }

    /// Write text followed by `\n`.
    pub fn write_line(&self, text: &str) {
        self.write_text(text);
        self.write_text("\n");
    }

    /// Write formatted text.
    pub fn write_args(&self, args: fmt::Arguments<'_>) {
        let mut uart = Uart { base: self.base };
        let _ = fmt::Write::write_fmt(&mut uart, args);
    }

    /// Bounded wait for the transmitter to report empty, then an ordering point.
    ///
    /// This waits (with [`TX_SPIN_LIMIT`]) for `LSR.TEMT`, which on a real 16550
    /// means the holding and shift registers are empty. It is still not proof of
    /// drain on the pinned QEMU model beyond what the model implements, and no
    /// hardware claim is made. It exists so the next step (machine exit) is not
    /// issued ahead of the bytes in the program order.
    pub fn sync(&self) {
        let mut spins = 0;
        while self.read_reg(LSR) & LSR_TEMT == 0 {
            spins += 1;
            if spins >= TX_SPIN_LIMIT {
                return;
            }
            core::hint::spin_loop();
        }
    }
}

impl fmt::Write for Uart {
    fn write_str(&mut self, text: &str) -> fmt::Result {
        self.write_text(text);
        Ok(())
    }
}
