//! CPU state probes and parking.
//!
//! These are read-only observations of the mode `boot.s` established, plus an
//! unconditional halt. Like their AArch64 counterparts in `arch-aarch64::cpu`,
//! they are plain functions rather than capabilities: nothing can be corrupted
//! by reading a control register twice, and there is nothing to hand out. They
//! exist so the composition crate can *check* the documented entry state instead
//! of assuming it.
//!
//! Nothing here changes control registers: the mode transition belongs to the
//! boot assembly, and widening it here would make the trusted entry story
//! harder to audit.

use core::arch::asm;

/// `CR0.PE` (bit 0): protected mode enabled.
const CR0_PE: u64 = 1 << 0;
/// `CR0.PG` (bit 31): paging enabled (with `EFER.LME`, this implies IA-32e).
const CR0_PG: u64 = 1 << 31;
/// `CR4.PAE` (bit 5): physical address extension, a long-mode prerequisite.
const CR4_PAE: u64 = 1 << 5;
/// `EFER.LME` (bit 8): long mode enable.
const EFER_LME: u64 = 1 << 8;
/// `EFER.LMA` (bit 10): long mode active (read-only, set by the CPU).
const EFER_LMA: u64 = 1 << 10;
/// `RFLAGS.IF` (bit 9): maskable interrupt enable.
const RFLAGS_IF: u64 = 1 << 9;
/// `CPUID.8000_0001H:EDX.LM` (bit 29): 64-bit mode supported.
const CPUID_EDX_LM: u32 = 1 << 29;

/// Read `CR0`.
pub fn cr0() -> u64 {
    let value: u64;
    // SAFETY: reading CR0 at ring 0 has no side effects and no memory operand.
    unsafe { asm!("mov {}, cr0", out(reg) value, options(nomem, nostack, preserves_flags)) };
    value
}

/// Read `CR3` (the PML4 physical address, since the probe has no PCID).
pub fn cr3() -> u64 {
    let value: u64;
    // SAFETY: reading CR3 at ring 0 has no side effects and no memory operand.
    unsafe { asm!("mov {}, cr3", out(reg) value, options(nomem, nostack, preserves_flags)) };
    value
}

/// Read `CR4`.
pub fn cr4() -> u64 {
    let value: u64;
    // SAFETY: reading CR4 at ring 0 has no side effects and no memory operand.
    unsafe { asm!("mov {}, cr4", out(reg) value, options(nomem, nostack, preserves_flags)) };
    value
}

/// Read `IA32_EFER` (MSR `0xc000_0080`).
pub fn efer() -> u64 {
    let low: u32;
    let high: u32;
    // SAFETY: `rdmsr` at ring 0 for the documented EFER index is a pure read.
    unsafe {
        asm!(
            "rdmsr",
            in("ecx") 0xc000_0080u32,
            out("eax") low,
            out("edx") high,
            options(nomem, nostack, preserves_flags),
        );
    }
    (u64::from(high) << 32) | u64::from(low)
}

/// Did the CPU actually enter IA-32e (64-bit) mode?
///
/// True exactly when paging, protection, PAE and both `EFER` long-mode bits are
/// set, which is the state `boot.s` claims to establish.
pub fn in_long_mode() -> bool {
    let cr0 = cr0();
    let cr4 = cr4();
    let efer = efer();
    cr0 & CR0_PE != 0
        && cr0 & CR0_PG != 0
        && cr4 & CR4_PAE != 0
        && efer & EFER_LME != 0
        && efer & EFER_LMA != 0
}

/// Are maskable interrupts enabled? The probe requires them masked throughout.
pub fn interrupts_enabled() -> bool {
    let flags: u64;
    // SAFETY: `pushfq`/`pop` round-trips RFLAGS on the current stack, which is
    // the boot stack and valid by construction, and restores `%rsp` exactly.
    // `nostack` is deliberately **not** claimed: `pushfq` stores below `%rsp`,
    // so the compiler must not assume that memory (including any red zone) is
    // untouched. `preserves_flags` is claimed because neither instruction
    // modifies RFLAGS; `nomem` is not, because the push writes memory.
    unsafe { asm!("pushfq", "pop {0}", out(reg) flags, options(preserves_flags)) };
    flags & RFLAGS_IF != 0
}

/// Does the CPU report 64-bit (long mode) support in CPUID?
///
/// `CPUID.8000_0000H:EAX` is the highest extended leaf; `LM` is bit 29 of
/// EDX for leaf `8000_0001H`. This is the architecture's own statement that the
/// mode we are already running in is supported, so it can only fail on a
/// mislaunched image.
pub fn long_mode_supported() -> bool {
    let max_extended = core::arch::x86_64::__cpuid(0x8000_0000).eax;
    max_extended >= 0x8000_0001 && core::arch::x86_64::__cpuid(0x8000_0001).edx & CPUID_EDX_LM != 0
}

/// Halt the current CPU forever with interrupts masked.
///
/// The fallback when the fixed QEMU exit device is unavailable, and the
/// fail-stop for a diverged boot path.
pub fn park() -> ! {
    loop {
        // SAFETY: `cli` and `hlt` at ring 0 are unconditional local actions with
        // no memory operand; the loop makes this a deliberate, documented halt.
        unsafe { asm!("cli", "hlt", options(nomem, nostack)) };
    }
}
