//! PL011 UART console on QEMU `virt`, as a *capability*.
//!
//! # Shape of the API
//!
//! [`Uart`] is a handle carrying the register base of the single PL011
//! instance M1 touches. It is obtained exactly once, by the boot trampoline
//! (`crate::boot::keruba_arch_entry`), and handed to the composition crate as
//! an argument. There is no global console object and no module-level
//! `write()`: composition code that was not given a `Uart` cannot write to the
//! serial port. `Uart::claim` is `pub(crate)`, so the composition crate cannot
//! manufacture one either.
//!
//! The one exception is the panic path, which cannot receive arguments; it is
//! isolated in [`crate::emergency`] and documented there.
//!
//! # Hardware contract
//!
//! * Instance: `UART0` at physical `0x0900_0000` (QEMU `virt` memory map),
//!   4 KiB of MMIO, no DMA, interrupts never used.
//! * Reference clock assumed by the baud divisors: 24 MHz (QEMU `virt`).
//! * The MMU is off for all of M1, so these accesses are Device-nGnRnE: not
//!   cached, not reordered, not speculated. No cache maintenance is needed.
//! * [`Uart::sync`] orders the accesses before it; it does **not** wait for the
//!   transmit FIFO to drain. See the note on that method.
//!
//! # Failure containment
//!
//! A polled UART can wedge. Every wait here is bounded: after
//! [`TX_SPIN_LIMIT`] iterations the byte is dropped instead of spinning
//! forever, so a broken console cannot deadlock either the boot path or the
//! panic path.

use core::fmt;

/// PL011 instance used by QEMU `virt` for the first serial port.
const UART0_BASE: usize = 0x0900_0000;

// Register offsets, ARM PL011 TRM.
const DR: usize = 0x00;
const FR: usize = 0x18;
const IBRD: usize = 0x24;
const FBRD: usize = 0x28;
const LCR_H: usize = 0x2c;
const CR: usize = 0x30;
const IMSC: usize = 0x38;
const ICR: usize = 0x44;

/// `FR.TXFF`: transmit FIFO full.
const FR_TXFF: u32 = 1 << 5;
/// `CR.UARTEN` | `CR.TXE` | `CR.RXE`.
const CR_ENABLE_RXTX: u32 = (1 << 0) | (1 << 8) | (1 << 9);
/// `LCR_H.FEN` | `LCR_H.WLEN = 8 bits`.
const LCR_H_8N1_FIFO: u32 = (1 << 4) | (0b11 << 5);
/// `ICR` all-flags value on PL011.
const ICR_CLEAR_ALL: u32 = 0x7ff;

/// 24 MHz / (16 * 115200 baud) = 13.0208 -> integer 13, fraction 1.
const IBRD_115200: u32 = 13;
/// See [`IBRD_115200`].
const FBRD_115200: u32 = 1;

/// Upper bound on `FR.TXFF` spin iterations per byte before the byte is
/// dropped (see the module docs).
pub const TX_SPIN_LIMIT: u32 = 1_000_000;

/// Handle to the one programmed PL011 instance.
///
/// `#[repr(C)]` and a single `usize` so it can cross the `extern "C"` boundary
/// between the boot trampoline and the composition entry point; the field is
/// private so the only way to obtain a handle is through this module.
#[repr(C)]
pub struct Uart {
    base: usize,
}

impl Uart {
    /// Take and program the serial device. Called once, by the boot trampoline.
    ///
    /// Programming happens here rather than in composition code: the handle is
    /// only ever handed out already programmed, at 115200 8N1 with FIFOs on and
    /// all interrupt sources masked. QEMU's model happens to work from its
    /// reset state, but the sequence is written down rather than assumed.
    pub(crate) fn claim() -> Uart {
        let uart = Uart { base: UART0_BASE };
        uart.program();
        uart
    }

    /// Re-claim the same device for the panic path *without* reprogramming, so
    /// bytes already in flight are not discarded by a FIFO reset.
    ///
    /// See [`crate::emergency`] for why this is sound; it is not part of the
    /// normal capability flow.
    pub(crate) fn reclaim_for_emergency() -> Uart {
        Uart { base: UART0_BASE }
    }

    /// 8N1, FIFOs enabled, all interrupt sources masked. Idempotent.
    fn program(&self) {
        self.write_reg(CR, 0);
        self.write_reg(ICR, ICR_CLEAR_ALL);
        self.write_reg(IMSC, 0);
        self.write_reg(IBRD, IBRD_115200);
        self.write_reg(FBRD, FBRD_115200);
        self.write_reg(LCR_H, LCR_H_8N1_FIFO);
        self.write_reg(CR, CR_ENABLE_RXTX);
        self.sync();
    }

    fn write_reg(&self, offset: usize, value: u32) {
        // SAFETY: `self.base + offset` is the PL011 register block the pinned
        // QEMU machine maps at 0x0900_0000. The address is 4-byte aligned, the
        // region is MMIO (Device-nGnRnE with the MMU off), and M1 maps no other
        // view of that page, so a volatile 32-bit store is the only access that
        // can be attributed to that register. The handle is only obtainable
        // through `Uart::claim`/`reclaim_for_emergency` above.
        unsafe {
            core::ptr::write_volatile((self.base + offset) as *mut u32, value);
        }
    }

    fn read_reg(&self, offset: usize) -> u32 {
        // SAFETY: same mapping and alignment argument as `write_reg`; the only
        // register read is `FR`, a read-only status register with no read side
        // effects on the PL011.
        unsafe { core::ptr::read_volatile((self.base + offset) as *const u32) }
    }

    /// Push one byte into the transmit FIFO, waiting (bounded) while it is full.
    fn write_byte(&self, byte: u8) {
        let mut spins = 0;
        while self.read_reg(FR) & FR_TXFF != 0 {
            spins += 1;
            if spins >= TX_SPIN_LIMIT {
                // Console hardware is wedged; dropping the byte beats hanging.
                return;
            }
            core::hint::spin_loop();
        }
        self.write_reg(DR, u32::from(byte));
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
        // `fmt::Write` for `Uart` cannot fail, so this cannot fail either.
        let mut uart = Uart { base: self.base };
        let _ = fmt::Write::write_fmt(&mut uart, args);
    }

    /// Ordering point for every access issued before it.
    ///
    /// This is `dsb sy` + `isb`: it makes prior MMIO writes visible to the
    /// device *before* the following instructions. It is **not** a drain: it
    /// does not wait for `FR.BUSY`/`FR.TXFE`, so it does not promise that
    /// bytes have left the shift register. M1 does not need that promise on the
    /// pinned QEMU model, where a chardev write happens synchronously with the
    /// MMIO store, and the smoke test's evidence is the bytes it read back, not
    /// an assumption about drain. Real hardware would need an explicit
    /// `FR.TXFE` wait before power-off, which M1 deliberately does not have.
    pub fn sync(&self) {
        crate::cpu::full_barrier();
    }
}

impl fmt::Write for Uart {
    fn write_str(&mut self, text: &str) -> fmt::Result {
        self.write_text(text);
        Ok(())
    }
}

#[cfg(feature = "entry-probe")]
impl Uart {
    /// Preserve binary data, including NULs and bytes outside UTF-8.
    pub fn transmit(&self, byte: u8) {
        self.write_byte(byte);
    }

    /// Only the single-owner serial driver consumes RX. Reading DR dequeues a
    /// byte, so never read it speculatively while RXFE is set.
    pub fn receive(&mut self) -> Option<u8> {
        if self.read_reg(FR) & (1 << 4) != 0 {
            return None;
        }
        // SAFETY: the same fixed device mapping as FR. RX is enabled by
        // claim(), and no IRQ or other component can consume the byte.
        Some(unsafe { core::ptr::read_volatile((self.base + DR) as *const u32) } as u8)
    }
}
