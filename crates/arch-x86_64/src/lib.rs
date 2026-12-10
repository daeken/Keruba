//! x86-64 (long mode, ring 0) platform layer for the Keruba serial boot probe.
//!
//! # Why this crate exists
//!
//! It is the sibling of `arch-aarch64` named in the M1 layout paragraph of
//! `docs/architecture.md`: the same role (platform library, all `unsafe`, the
//! boot entry and the console capability), a different architecture. The
//! composition crate (`kernel`) stays `#![deny(unsafe_code)]` and never names a
//! port, register or device address.
//!
//! # Scope
//!
//! This is the *early x86-64 serial boot probe*, not an x86-64 kernel. It runs
//! one CPU in long mode, prints one line on COM1 and stops the machine. It has
//! **no** userspace, scheduler, interrupt handling, device drivers, allocator,
//! MMU policy (only the minimal identity map the boot transition needs), SMP,
//! Linux ABI, or verification claim. `docs/x86-boot-contract.md` is normative.
//!
//! # Shape of the interface
//!
//! * [`boot`] is the assembly entry (`boot.s`) plus the trusted bootstrap step
//!   that mints the [`console::Uart`] capability.
//! * [`console::Uart`] can only be obtained through that step; it is passed to
//!   the composition crate as an argument.
//! * [`emergency`] is the one documented ambient path (a `#[panic_handler]`
//!   cannot receive the capability).
//! * [`cpu`] holds read-only register probes and `park`, [`exit`] the fixed
//!   QEMU test-device stop.
//!
//! # Boot contract (normative summary)
//!
//! * Machine: QEMU `pc-q35-10.0`, `-accel tcg,thread=single`, `-cpu qemu64-v1`,
//!   `-smp 1`, `-m 128`. QEMU's own `-kernel` ELF loader loads the image's
//!   `PT_LOAD` segments and requires the PVH (x86/HVM direct boot) ELF note;
//!   its `pvh.bin` option ROM then hands off to the 32-bit protected-mode entry
//!   named there (`0x0010_0000`) with paging off and `%ebx` = the `start_info`
//!   physical address. The PVH ABI also guarantees flat *cached* `CS`/`DS`/
//!   `ES`/`SS` descriptors (base 0, limit `0xFFFF_FFFF`) with unspecified
//!   selector values, `CR4` all clear, and `EFLAGS` with VM, IF and TF clear;
//!   every other register and flag bit is unspecified. The note is Xen type 18
//!   (`XEN_ELFNOTE_PHYS32_ENTRY`); there is no multiboot header and no `%eax`
//!   magic to recognise. Until the far jump and the reloads after it, `boot.s`
//!   uses those cached descriptors (`rep stosb` via `ES`, `lgdt` via `DS`) and
//!   no selector value; `LGDT` itself does not disturb the cache.
//! * `boot.s` enables PAE/`EFER.LME`/`CR0.PG`, identity maps the first 2 MiB
//!   with one 2 MiB page, and far-jumps into 64-bit mode.
//! * Memory: linked at `0x0010_0000`; the whole image and the 64 KiB boot stack
//!   fit inside that mapped 2 MiB. Nothing else is mapped and no RAM is
//!   claimed. COM1 is port I/O, which needs no mapping.
//! * Devices: exactly two, both fixed and private to bootstrap - the 16550 COM1
//!   UART (polled, interrupts masked) and QEMU's `isa-debug-exit` test device
//!   on I/O port `0x501`, used to stop the machine. No interrupt controller,
//!   timer, PCI, ACPI or MMIO is touched.
//! * Exit: write `0x10` (normal) or `0x11` (panic) to `isa-debug-exit`, which
//!   ends QEMU with status `(code << 1) | 1`; if the device is absent the write
//!   is ignored and the CPU parks in `cli; hlt`.
//!
//! # Other targets
//!
//! The crate is compiled only for `x86_64`; anywhere else it is an empty
//! library, so `cargo build --workspace` and `--all-features` keep working on
//! the AArch64 default target. Nothing here is "portable" and nothing silently
//! degrades: the modules simply do not exist off x86-64, and `kernel` never
//! depends on this crate for another architecture.
#![no_std]
#![cfg(target_arch = "x86_64")]

pub mod boot;
pub mod console;
pub mod cpu;
pub mod emergency;
pub mod exit;
