//! The vector gate image: one armed GIC group, one slot, one gate.
//!
//! `src/vector_main.rs` is the bin root and the narrative; this module is the
//! AArch64 image body and the only place in this bin that owns `unsafe`.
//!
//! The image compiles the same `vectors.s` source the clean image compiles - the same sixteen
//! slot bodies, the same recoverable handler, the same pinned record - plus two
//! of this image's own sources: `src/vector_gate.s` (the gate's register read)
//! and exactly one `src/probe_<row>.s` (the scenario prologue and its site
//! label). It installs no regime: the MMU stays off, so every address here is a
//! physical address, exactly as the M1 boot contract hands the image over.
//!
//! The GIC programming in this module is deliberately image-local rather than a
//! reuse of `arch-aarch64`'s private `entry`/`gic` modules: those belong to the
//! reviewed M2 entry probe's `entry-probe` feature, and this image must not move
//! that contract or its digest. It is the same fixed `virt` GICv3 map and the
//! same register sequence, extended with Group 0 and the stray-SGI self-test.

#![allow(unsafe_code)]

use core::arch::{asm, global_asm};
use core::fmt::Write as _;
use core::panic::PanicInfo;
use core::ptr::addr_of;

use arch_aarch64::console::Uart;
use arch_aarch64::{cpu, emergency};

global_asm!(include_str!("vectors.s"));
global_asm!(include_str!("vector_gate.s"));

// --- Scenario selection -----------------------------------------------------

/// One build = one scenario. The prologue source, the slot offset the scenario
/// expects to be taken through, and every gate expectation are chosen together
/// in the same `selected` module, so `--all-features` cannot pair one row's
/// prologue with another row's expectations.
///
/// Precedence, when several features are selected: `row-sp0-irq`,
/// `row-sp0-fiq`, `row-spx-irq`, `row-spx-fiq`, `row-lower-a64-sync`,
/// `row-lower-a64-irq`, `row-lower-a64-fiq`, `row-lower-a32-sync`,
/// `row-lower-a32-irq`, `row-lower-a32-fiq`, `gate-fail-wrong-kind`,
/// `gate-fail-stray-intid`, `gate-fail-wrong-spsr`, `gate-fail-wrong-elr`. The
/// runner selects exactly one; the order exists only so the checked
/// `--workspace --all-features --release` build links.
pub(crate) struct Scenario {
    /// Printed in the action line and used to bind the log to the build.
    row: &'static str,
    /// Retained in .rodata so the runner can prove which build it booted.
    marker: &'static str,
    /// True for the FIQ rows (Group 0); false for the IRQ rows (Group 1).
    group0: bool,
    /// `kind` the slot's own body forwards to the gate.
    kind_expected: u64,
    /// `SPSR_EL1` frozen at exception entry.
    spsr_expected: u64,
    /// INTID the CPU interface must acknowledge.
    intid_expected: u64,
    /// Offset from `__m2bv_site` the gate expects `ELR_EL1` to hold. Zero for
    /// the loop-site rows; the two sync rows expect the SVC preferred return
    /// address, four bytes past the `svc` - the next instruction, because an
    /// A64 and an A32 instruction are both four bytes - and the wrong-ELR
    /// self-test is the one build that names a value the machine does not
    /// deliver.
    elr_bias: u64,
    /// Self-test only: a second pending INTID (higher priority than the PPI).
    sgi: Option<u32>,
}

// Note on the SPSR values: entering an IRQ (F) from EL1 records PSTATE with
// DAIF masked except the unmasked bit (I = 0x80, F = 0x40), the mode the
// prologue selected (EL1t = 0b0100 for the SP_EL0 rows, EL1h = 0b0101 for the
// SP_ELx rows), and the NZCV the prologue cleared. That is 0x344/0x384 for
// SP_EL0 and 0x345/0x385 for SP_ELx. The runner pins the same numbers.
//
// The lower-EL rows are the other way round: their prologue writes SPSR_EL1
// itself and `eret` loads PSTATE from it, so the word the exception entry saves
// is the word the row wrote - EL0t (mode 0b0000) with NZCV zero and D/A/I/F as
// the literal in that row's source. The row's own `eret` is the only writer, so
// 0x3c0 (sync, all masked), 0x340 (IRQ, I clear) and 0x380 (FIQ, F clear) are
// that literal read back; the gate compares the whole 64-bit readback, so the
// pin is on this model's eret preserving D and A at EL0 rather than on an
// architectural rule for them.
//
// The three lower-EL AArch32 rows write a word read in the AArch32 view, not
// the AArch64 one: `M[4] = 1` (`nRW`) with `M[3:0] = 0b0000` is AArch32 User
// mode, `[5]` is `T` (clear, so A32 rather than T32), `[9]` is `CPSR.E` (clear)
// and there is no `D` bit. The literals are the masked ARM-state User words
// 0x1d0, 0x150 and 0x190; the equality pins the model's readback of the whole
// 64-bit word, including the fields this view names differently.

#[cfg(feature = "row-sp0-irq")]
mod selected {
    use super::Scenario;
    use core::arch::global_asm;
    global_asm!(include_str!("probe_sp0_irq.s"));
    pub(crate) const SCENARIO: Scenario = Scenario {
        row: "sp0-irq",
        marker: "M2b vector gate row sp0-irq",
        group0: false,
        kind_expected: 1,
        spsr_expected: 0x344,
        intid_expected: 30,
        elr_bias: 0,
        sgi: None,
    };
}

#[cfg(all(feature = "row-sp0-fiq", not(feature = "row-sp0-irq")))]
mod selected {
    use super::Scenario;
    use core::arch::global_asm;
    global_asm!(include_str!("probe_sp0_fiq.s"));
    pub(crate) const SCENARIO: Scenario = Scenario {
        row: "sp0-fiq",
        marker: "M2b vector gate row sp0-fiq",
        group0: true,
        kind_expected: 2,
        spsr_expected: 0x384,
        intid_expected: 30,
        elr_bias: 0,
        sgi: None,
    };
}

#[cfg(all(
    feature = "row-spx-irq",
    not(any(feature = "row-sp0-irq", feature = "row-sp0-fiq"))
))]
mod selected {
    use super::Scenario;
    use core::arch::global_asm;
    global_asm!(include_str!("probe_spx_irq.s"));
    pub(crate) const SCENARIO: Scenario = Scenario {
        row: "spx-irq",
        marker: "M2b vector gate row spx-irq",
        group0: false,
        kind_expected: 5,
        spsr_expected: 0x345,
        intid_expected: 30,
        elr_bias: 0,
        sgi: None,
    };
}

#[cfg(all(
    feature = "row-spx-fiq",
    not(any(
        feature = "row-sp0-irq",
        feature = "row-sp0-fiq",
        feature = "row-spx-irq"
    ))
))]
mod selected {
    use super::Scenario;
    use core::arch::global_asm;
    global_asm!(include_str!("probe_spx_fiq.s"));
    pub(crate) const SCENARIO: Scenario = Scenario {
        row: "spx-fiq",
        marker: "M2b vector gate row spx-fiq",
        group0: true,
        kind_expected: 6,
        spsr_expected: 0x385,
        intid_expected: 30,
        elr_bias: 0,
        sgi: None,
    };
}

// Lower-EL AArch64 rows: the prologue eret's to EL0 and the slot taken is one
// of the four lower-EL slots. Each row's SPSR and ELR expectations are the two
// registers its own `eret` wrote - the `movz` literal and the `adr` target in
// `probe_lower_a64_<row>.s` - so neither is a measurement taken separately; the
// sync row's ELR bias is the SVC preferred return address, four bytes past the
// `svc`, and the interrupt rows' bias is zero because their EL0 loop is the one
// instruction that context can have reached.
#[cfg(all(
    feature = "row-lower-a64-sync",
    not(any(
        feature = "row-sp0-irq",
        feature = "row-sp0-fiq",
        feature = "row-spx-irq",
        feature = "row-spx-fiq"
    ))
))]
mod selected {
    use super::Scenario;
    use core::arch::global_asm;
    global_asm!(include_str!("probe_lower_a64_sync.s"));
    pub(crate) const SCENARIO: Scenario = Scenario {
        row: "lower-a64-sync",
        marker: "M2b vector gate row lower-a64-sync",
        group0: false,
        kind_expected: 8,
        spsr_expected: 0x3c0,
        intid_expected: 30,
        elr_bias: 4,
        sgi: None,
    };
}

#[cfg(all(
    feature = "row-lower-a64-irq",
    not(any(
        feature = "row-sp0-irq",
        feature = "row-sp0-fiq",
        feature = "row-spx-irq",
        feature = "row-spx-fiq",
        feature = "row-lower-a64-sync"
    ))
))]
mod selected {
    use super::Scenario;
    use core::arch::global_asm;
    global_asm!(include_str!("probe_lower_a64_irq.s"));
    pub(crate) const SCENARIO: Scenario = Scenario {
        row: "lower-a64-irq",
        marker: "M2b vector gate row lower-a64-irq",
        group0: false,
        kind_expected: 9,
        spsr_expected: 0x340,
        intid_expected: 30,
        elr_bias: 0,
        sgi: None,
    };
}

#[cfg(all(
    feature = "row-lower-a64-fiq",
    not(any(
        feature = "row-sp0-irq",
        feature = "row-sp0-fiq",
        feature = "row-spx-irq",
        feature = "row-spx-fiq",
        feature = "row-lower-a64-sync",
        feature = "row-lower-a64-irq"
    ))
))]
mod selected {
    use super::Scenario;
    use core::arch::global_asm;
    global_asm!(include_str!("probe_lower_a64_fiq.s"));
    pub(crate) const SCENARIO: Scenario = Scenario {
        row: "lower-a64-fiq",
        marker: "M2b vector gate row lower-a64-fiq",
        group0: true,
        kind_expected: 10,
        spsr_expected: 0x380,
        intid_expected: 30,
        elr_bias: 0,
        sgi: None,
    };
}

// Lower-EL AArch32 rows: the same eight-instruction preamble, the same
// declaration, but the `eret` targets AArch32 User mode and the site's words
// are raw A32 encodings. The sync row's `svc` is four bytes and its preferred
// return address is the next instruction, so the bias is four; the interrupt
// rows' site is the loop the interrupted context was executing, so theirs is
// zero. The site words are emitted with the assembler's `.inst` directive,
// which is why the disassembler renders them as units of the executable
// section (as `<unknown>` and as an unrelated AArch64 mnemonic) instead of as
// `.word` data.
#[cfg(all(
    feature = "row-lower-a32-sync",
    not(any(
        feature = "row-sp0-irq",
        feature = "row-sp0-fiq",
        feature = "row-spx-irq",
        feature = "row-spx-fiq",
        feature = "row-lower-a64-sync",
        feature = "row-lower-a64-irq",
        feature = "row-lower-a64-fiq"
    ))
))]
mod selected {
    use super::Scenario;
    use core::arch::global_asm;
    global_asm!(include_str!("probe_lower_a32_sync.s"));
    pub(crate) const SCENARIO: Scenario = Scenario {
        row: "lower-a32-sync",
        marker: "M2b vector gate row lower-a32-sync",
        group0: false,
        kind_expected: 12,
        spsr_expected: 0x1d0,
        intid_expected: 30,
        elr_bias: 4,
        sgi: None,
    };
}

#[cfg(all(
    feature = "row-lower-a32-irq",
    not(any(
        feature = "row-sp0-irq",
        feature = "row-sp0-fiq",
        feature = "row-spx-irq",
        feature = "row-spx-fiq",
        feature = "row-lower-a64-sync",
        feature = "row-lower-a64-irq",
        feature = "row-lower-a64-fiq",
        feature = "row-lower-a32-sync"
    ))
))]
mod selected {
    use super::Scenario;
    use core::arch::global_asm;
    global_asm!(include_str!("probe_lower_a32_irq.s"));
    pub(crate) const SCENARIO: Scenario = Scenario {
        row: "lower-a32-irq",
        marker: "M2b vector gate row lower-a32-irq",
        group0: false,
        kind_expected: 13,
        spsr_expected: 0x150,
        intid_expected: 30,
        elr_bias: 0,
        sgi: None,
    };
}

#[cfg(all(
    feature = "row-lower-a32-fiq",
    not(any(
        feature = "row-sp0-irq",
        feature = "row-sp0-fiq",
        feature = "row-spx-irq",
        feature = "row-spx-fiq",
        feature = "row-lower-a64-sync",
        feature = "row-lower-a64-irq",
        feature = "row-lower-a64-fiq",
        feature = "row-lower-a32-sync",
        feature = "row-lower-a32-irq"
    ))
))]
mod selected {
    use super::Scenario;
    use core::arch::global_asm;
    global_asm!(include_str!("probe_lower_a32_fiq.s"));
    pub(crate) const SCENARIO: Scenario = Scenario {
        row: "lower-a32-fiq",
        marker: "M2b vector gate row lower-a32-fiq",
        group0: true,
        kind_expected: 14,
        spsr_expected: 0x190,
        intid_expected: 30,
        elr_bias: 0,
        sgi: None,
    };
}

// Self-test: the `sp0-irq` prologue and context, but the gate expects the
// `+0x280` slot's kind. The terminal path must print FAIL naming `kind`.
#[cfg(all(
    feature = "gate-fail-wrong-kind",
    not(any(
        feature = "row-sp0-irq",
        feature = "row-sp0-fiq",
        feature = "row-spx-irq",
        feature = "row-spx-fiq",
        feature = "row-lower-a64-sync",
        feature = "row-lower-a64-irq",
        feature = "row-lower-a64-fiq",
        feature = "row-lower-a32-sync",
        feature = "row-lower-a32-irq",
        feature = "row-lower-a32-fiq"
    ))
))]
mod selected {
    use super::Scenario;
    use core::arch::global_asm;
    global_asm!(include_str!("probe_sp0_irq.s"));
    pub(crate) const SCENARIO: Scenario = Scenario {
        row: "fail-kind",
        marker: "M2b vector gate row fail-kind",
        group0: false,
        kind_expected: 5,
        spsr_expected: 0x344,
        intid_expected: 30,
        elr_bias: 0,
        sgi: None,
    };
}

// Self-test: the `spx-irq` prologue and context, every expectation right except
// that SGI 5 is armed at a higher priority, so the gate must acknowledge 5 and
// print FAIL naming only `intid`.
#[cfg(all(
    feature = "gate-fail-stray-intid",
    not(any(
        feature = "row-sp0-irq",
        feature = "row-sp0-fiq",
        feature = "row-spx-irq",
        feature = "row-spx-fiq",
        feature = "row-lower-a64-sync",
        feature = "row-lower-a64-irq",
        feature = "row-lower-a64-fiq",
        feature = "row-lower-a32-sync",
        feature = "row-lower-a32-irq",
        feature = "row-lower-a32-fiq",
        feature = "gate-fail-wrong-kind"
    ))
))]
mod selected {
    use super::Scenario;
    use core::arch::global_asm;
    global_asm!(include_str!("probe_spx_irq.s"));
    pub(crate) const SCENARIO: Scenario = Scenario {
        row: "fail-intid",
        marker: "M2b vector gate row fail-intid",
        group0: false,
        kind_expected: 5,
        spsr_expected: 0x345,
        intid_expected: 30,
        elr_bias: 0,
        sgi: Some(5),
    };
}

// Self-test: the `sp0-irq` prologue and context, every expectation right
// except the SPSR pin, which is given the `+0x280` row's `EL1h` value. One
// bit, the `SPSel` mode bit, differs; the terminal path must print FAIL naming
// `spsr`.
#[cfg(all(
    feature = "gate-fail-wrong-spsr",
    not(any(
        feature = "row-sp0-irq",
        feature = "row-sp0-fiq",
        feature = "row-spx-irq",
        feature = "row-spx-fiq",
        feature = "row-lower-a64-sync",
        feature = "row-lower-a64-irq",
        feature = "row-lower-a64-fiq",
        feature = "row-lower-a32-sync",
        feature = "row-lower-a32-irq",
        feature = "row-lower-a32-fiq",
        feature = "gate-fail-wrong-kind",
        feature = "gate-fail-stray-intid"
    ))
))]
mod selected {
    use super::Scenario;
    use core::arch::global_asm;
    global_asm!(include_str!("probe_sp0_irq.s"));
    pub(crate) const SCENARIO: Scenario = Scenario {
        row: "fail-spsr",
        marker: "M2b vector gate row fail-spsr",
        group0: false,
        kind_expected: 1,
        spsr_expected: 0x345,
        intid_expected: 30,
        elr_bias: 0,
        sgi: None,
    };
}

// Self-test: the `spx-irq` prologue and context, every expectation right
// except that the gate expects `ELR_EL1` four bytes past `__m2bv_site` - the
// alignment `udf` after the self-loop, not the loop. The terminal path must
// print FAIL naming `elr`.
#[cfg(all(
    feature = "gate-fail-wrong-elr",
    not(any(
        feature = "row-sp0-irq",
        feature = "row-sp0-fiq",
        feature = "row-spx-irq",
        feature = "row-spx-fiq",
        feature = "row-lower-a64-sync",
        feature = "row-lower-a64-irq",
        feature = "row-lower-a64-fiq",
        feature = "row-lower-a32-sync",
        feature = "row-lower-a32-irq",
        feature = "row-lower-a32-fiq",
        feature = "gate-fail-wrong-kind",
        feature = "gate-fail-stray-intid",
        feature = "gate-fail-wrong-spsr"
    ))
))]
mod selected {
    use super::Scenario;
    use core::arch::global_asm;
    global_asm!(include_str!("probe_spx_irq.s"));
    pub(crate) const SCENARIO: Scenario = Scenario {
        row: "fail-elr",
        marker: "M2b vector gate row fail-elr",
        group0: false,
        kind_expected: 5,
        spsr_expected: 0x345,
        intid_expected: 30,
        elr_bias: 4,
        sgi: None,
    };
}

#[cfg(not(any(
    feature = "row-sp0-irq",
    feature = "row-sp0-fiq",
    feature = "row-spx-irq",
    feature = "row-spx-fiq",
    feature = "row-lower-a64-sync",
    feature = "row-lower-a64-irq",
    feature = "row-lower-a64-fiq",
    feature = "row-lower-a32-sync",
    feature = "row-lower-a32-irq",
    feature = "row-lower-a32-fiq",
    feature = "gate-fail-wrong-kind",
    feature = "gate-fail-stray-intid",
    feature = "gate-fail-wrong-spsr",
    feature = "gate-fail-wrong-elr"
)))]
mod selected {
    use super::Scenario;
    // Never linked: the `compile_error!` below stops the build. It exists only so
    // the missing-scenario diagnostics do not cascade.
    pub(crate) const SCENARIO: Scenario = Scenario {
        row: "none",
        marker: "M2b vector gate row none",
        group0: false,
        kind_expected: 0,
        spsr_expected: 0,
        intid_expected: 0,
        elr_bias: 0,
        sgi: None,
    };
}

#[cfg(not(any(
    feature = "row-sp0-irq",
    feature = "row-sp0-fiq",
    feature = "row-spx-irq",
    feature = "row-spx-fiq",
    feature = "row-lower-a64-sync",
    feature = "row-lower-a64-irq",
    feature = "row-lower-a64-fiq",
    feature = "row-lower-a32-sync",
    feature = "row-lower-a32-irq",
    feature = "row-lower-a32-fiq",
    feature = "gate-fail-wrong-kind",
    feature = "gate-fail-stray-intid",
    feature = "gate-fail-wrong-spsr",
    feature = "gate-fail-wrong-elr"
)))]
compile_error!(
    "the vector gate image needs exactly one scenario feature: row-sp0-irq, \
     row-sp0-fiq, row-spx-irq, row-spx-fiq, row-lower-a64-sync, \
     row-lower-a64-irq, row-lower-a64-fiq, row-lower-a32-sync, \
     row-lower-a32-irq, row-lower-a32-fiq, gate-fail-wrong-kind, \
     gate-fail-stray-intid, gate-fail-wrong-spsr or gate-fail-wrong-elr"
);

use selected::SCENARIO;

// --- Symbols defined by the assembly and the linker script ------------------

unsafe extern "C" {
    static __m2bf_vectors: u8;
    static __m2bf_record: u8;
    static __stack_top: u8;
    /// The prologue's self-loop, the only instruction the interrupted context
    /// can have reached when the exception is taken.
    static __m2bv_site: u8;
    /// Enter the scenario prologue; diverges through the scenario's slot.
    fn __m2bv_probe(sp_el0: u64) -> !;
    /// Read (SPSR_EL1, ELR_EL1, acknowledged INTID) into `out`.
    fn __m2bv_gate_capture(group0: u64, out: *mut u64);
}

// --- Pinned values ----------------------------------------------------------

const PANIC_BANNER: &str = "¡AY KERUBA!";

/// Retained in .rodata so the runner can prove which image it booted; the
/// scenario marker below binds the boot to one row of it. Neither is printed.
const MODE_MARKER: &str = "M2b frame-pool current-EL vector gate probe";

const DAIF_ALL: u64 = 0x3c0;
const SCTLR_M: u64 = 1 << 0;

/// The vector page, from `linker-panic.ld`.
const VECTORS_ADDR: u64 = 0x0000_0000_4008_1000;
/// The pinned exception record, from `linker-panic.ld`.
const RECORD_ADDR: u64 = 0x0000_0000_4009_3000;
const RECORD_BYTES: u64 = 0x120;
const STACK_LO: u64 = 0x0000_0000_4009_4000;

// --- GICv3, pinned `virt` map -----------------------------------------------

const GICD_BASE: usize = 0x0800_0000;
const GICR_BASE: usize = 0x080A_0000;
const GICR_SGI_BASE: usize = GICR_BASE + 0x1_0000;

const GICD_CTLR: usize = 0x0000;
const GICD_PIDR2: usize = 0xFFE8;
const GICD_CTLR_RWP: u32 = 1 << 31;
const GICD_CTLR_DS: u32 = 1 << 6;
const GICD_CTLR_ARE_NS: u32 = 1 << 4;
const GICD_CTLR_ENABLE_GRP0: u32 = 1 << 0;
const GICD_CTLR_ENABLE_GRP1NS: u32 = 1 << 1;
const GICD_CTLR_ENABLE_GRP1S: u32 = 1 << 2;

const GICR_CTLR: usize = 0x0000;
const GICR_TYPER: usize = 0x0008;
const GICR_WAKER: usize = 0x0014;
const GICR_CTLR_RWP: u32 = 1 << 3;
const GICR_WAKER_PROCESSOR_SLEEP: u32 = 1 << 1;
const GICR_WAKER_CHILDREN_ASLEEP: u32 = 1 << 2;

const GICR_IGROUPR0: usize = 0x0080;
const GICR_ISENABLER0: usize = 0x0100;
const GICR_ISPENDR0: usize = 0x0200;
const GICR_IPRIORITYR: usize = 0x0400;
const GICR_ICFGR1: usize = 0x0C04;

/// Bounded polls for controller write completion and redistributor state. They
/// run only before the row's unmask, never in the gate path.
const POLL_LIMIT: u32 = 1_000_000;

/// The non-secure EL1 physical timer PPI of the pinned `virt` map (DTB PPI 14
/// + 16). The probe pends it by software; no timer is programmed.
const PPI_INTID: u32 = 30;
const PPI_PRIORITY: u32 = 0xA0;
/// The stray SGI self-test's INTID. Its priority number is lower than the PPI's
/// (which is the higher priority), so the distributor signals it first
/// regardless of any equal-priority tie rule, and the gate must see a non-30
/// acknowledge.
const SGI_PRIORITY: u32 = 0x80;

/// The state the action line reports, every field read back from the
/// controller rather than assumed.
struct Armed {
    arch: u32,
    ctlr: u32,
    igrpen: u64,
    enabled: bool,
    pending: bool,
    sgi_pending: bool,
}

// --- Composition entry point -----------------------------------------------

/// Composition entry point, called once from the reviewed M1 boot trampoline.
///
/// `#[unsafe(no_mangle)]` fixes the symbol the boot assembly reaches; the ABI is
/// contractually `extern "C" fn(Uart) -> !`, entered at EL1h with DAIF masked,
/// one core running, `.bss` zeroed, `SP_EL1` selected and a valid stack.
#[unsafe(no_mangle)]
pub extern "C" fn keruba_kernel_main(mut uart: Uart) -> ! {
    core::hint::black_box(MODE_MARKER.as_bytes());
    core::hint::black_box(SCENARIO.marker.as_bytes());

    check_entry_state();
    let _ = writeln!(
        uart,
        "M2B VECTOR GATE: boot ok, el={} spsel={} daif_masked={} aff0={} mmu_off={}",
        cpu::current_el(),
        cpu::sp_sel(),
        yes(read_daif() & DAIF_ALL == DAIF_ALL),
        cpu::mpidr_aff0(),
        yes(read_sctlr() & SCTLR_M == 0),
    );
    uart.sync();

    install_vectors();

    let armed = init_gic();
    // The GIC group number the row armed: 0 for FIQ, 1 for IRQ.
    let group = if SCENARIO.group0 { 0 } else { 1 };
    if let Some(intid) = SCENARIO.sgi {
        let _ = writeln!(
            uart,
            "M2B VECTOR GATE: row {}, gic arch={} ctlr={:#x} grp={} igrpen={} \
             enabled={} pending={} sgi={}",
            SCENARIO.row,
            armed.arch,
            armed.ctlr,
            group,
            armed.igrpen & 1,
            u8::from(armed.enabled),
            u8::from(armed.pending),
            intid,
        );
        if !armed.sgi_pending {
            fail("the stray SGI did not read back pending");
        }
    } else {
        let _ = writeln!(
            uart,
            "M2B VECTOR GATE: row {}, gic arch={} ctlr={:#x} grp={} igrpen={} \
             enabled={} pending={}",
            SCENARIO.row,
            armed.arch,
            armed.ctlr,
            group,
            armed.igrpen & 1,
            u8::from(armed.enabled),
            u8::from(armed.pending),
        );
    }
    uart.sync();

    // `SP_EL0` holds a mapped address here (no MMU, PA = VA), but nothing on
    // this path reads through it and an exception to EL1 selects `SP_EL1`, so a
    // handler that self-faults builds its frame there: a review build put
    // `0x5000_0000` in `sp_el0` and the slot still took and reached the banner.
    let sp_el0 = addr_of!(__stack_top) as u64;

    // SAFETY: `check_entry_state` established EL1h with a valid `SP_EL1` and DAIF
    // masked; the vector table is installed and read back; the one GIC group and
    // PPI this scenario arms are configured and pending; `sp_el0` is a mapped
    // address in this image's own stack. The call diverges: the prologue unmasks
    // its one exception class and the slot's terminal body reaches the gate.
    unsafe { __m2bv_probe(sp_el0) }
}

// --- Entry state and vectors ------------------------------------------------

fn check_entry_state() {
    if cpu::current_el() != 1 {
        fail("the image must enter at EL1");
    }
    if cpu::sp_sel() != 1 {
        fail("SP_EL1 must be selected (EL1h) at entry");
    }
    if cpu::mpidr_aff0() != 0 {
        fail("only affinity 0 may run (QEMU -smp 1)");
    }
    if read_daif() & DAIF_ALL != DAIF_ALL {
        fail("the image must run with DAIF masked");
    }
    if read_sctlr() & SCTLR_M != 0 {
        fail("this image requires the MMU off, and it is on");
    }
}

/// Install the vector table and check the two sections `linker-panic.ld` pins.
fn install_vectors() {
    let vbar = addr_of!(__m2bf_vectors) as u64;
    if vbar != VECTORS_ADDR || vbar & 0x7ff != 0 {
        fail("the vector table is not at the 2 KiB aligned contract address");
    }
    let record = addr_of!(__m2bf_record) as u64;
    if record != RECORD_ADDR || record & 0xf != 0 {
        fail("the exception record is not at the pinned, aligned address");
    }
    if record + RECORD_BYTES > STACK_LO {
        fail("the exception record overlaps the stack");
    }
    write_vbar(vbar);
    isb();
    if read_vbar() != vbar {
        fail("VBAR_EL1 readback does not match the installed vectors");
    }
}

// --- GICv3 setup ------------------------------------------------------------

/// Configure exactly one interrupt source and enable exactly one group.
///
/// Every step is read back. A deviation panics before DAIF is touched, so a
/// controller this image does not recognise never gets an unmask.
fn init_gic() -> Armed {
    if gicd_arch_revision() != 3 {
        fail("GICD_PIDR2.ArchRev is not 3 (this is not the pinned GICv3)");
    }
    check_redistributor_affinity();

    // Single-security-state mode with affinity routing, every group disabled,
    // whatever a previous boot stage left behind. A non-single-security GIC is
    // not this profile (as in the reviewed entry probe).
    let ctlr = read32(GICD_BASE + GICD_CTLR);
    write32(
        GICD_BASE + GICD_CTLR,
        (ctlr | GICD_CTLR_DS | GICD_CTLR_ARE_NS)
            & !(GICD_CTLR_ENABLE_GRP0 | GICD_CTLR_ENABLE_GRP1NS | GICD_CTLR_ENABLE_GRP1S),
    );
    wait_gicd_rwp();
    let ctlr = read32(GICD_BASE + GICD_CTLR);
    if ctlr & GICD_CTLR_DS == 0 || ctlr & GICD_CTLR_ARE_NS == 0 {
        fail("the distributor did not take single-security-state affinity routing");
    }
    if ctlr & (GICD_CTLR_ENABLE_GRP0 | GICD_CTLR_ENABLE_GRP1NS | GICD_CTLR_ENABLE_GRP1S) != 0 {
        fail("the distributor did not start with every group disabled");
    }

    wake_redistributor();
    init_cpu_interface();
    configure_ppi();
    if let Some(intid) = SCENARIO.sgi {
        if SCENARIO.group0 {
            fail("the stray-SGI self-test is a Group 1 scenario");
        }
        configure_sgi(intid);
    }
    enable_distributor_group();
    enable_cpu_group();
    barrier();

    // Make the armed source pending by software: the row then has no timing
    // component and no timer programming. `GICR_ISPENDR0` is write-1-to-set.
    let mut bits = 1u32 << PPI_INTID;
    if let Some(intid) = SCENARIO.sgi {
        bits |= 1u32 << intid;
    }
    write32(GICR_SGI_BASE + GICR_ISPENDR0, bits);
    barrier();
    let pending = read32(GICR_SGI_BASE + GICR_ISPENDR0);
    if pending & (1u32 << PPI_INTID) == 0 {
        fail("the armed PPI did not read back pending");
    }
    let sgi_pending = match SCENARIO.sgi {
        Some(intid) => {
            let set = pending & (1u32 << intid) != 0;
            if !set {
                fail("the stray SGI did not read back pending");
            }
            set
        }
        None => false,
    };

    // Final readback, in the state the prologue will see.
    let ctlr = read32(GICD_BASE + GICD_CTLR);
    let want = if SCENARIO.group0 {
        GICD_CTLR_ENABLE_GRP0
    } else {
        GICD_CTLR_ENABLE_GRP1NS
    };
    if ctlr & want == 0 {
        fail("the distributor's armed group is not enabled");
    }
    let igrpen = read_igrpen();
    if igrpen & 1 == 0 {
        fail("the CPU interface's armed group is not enabled");
    }
    let enabled = read32(GICR_SGI_BASE + GICR_ISENABLER0) & (1u32 << PPI_INTID) != 0;
    if !enabled {
        fail("the armed PPI is not enabled");
    }

    Armed {
        arch: gicd_arch_revision(),
        ctlr,
        igrpen,
        enabled,
        pending: pending & (1u32 << PPI_INTID) != 0,
        sgi_pending,
    }
}

fn gicd_arch_revision() -> u32 {
    (read32(GICD_BASE + GICD_PIDR2) >> 4) & 0xf
}

fn check_redistributor_affinity() {
    let typer = read64(GICR_BASE + GICR_TYPER);
    // `GICR_TYPER.Affinity_Value` occupies bits [63:32], Aff3 at [63:56] down to
    // Aff0 at [39:32]. Pack the same order from `MPIDR_EL1`.
    let affinity = (typer >> 32) & 0xffff_ffff;
    let mpidr = cpu::mpidr();
    let packed = ((mpidr >> 32) & 0xff) << 24
        | ((mpidr >> 16) & 0xff) << 16
        | ((mpidr >> 8) & 0xff) << 8
        | (mpidr & 0xff);
    if affinity != packed {
        fail("GICR_TYPER affinity is not this PE's MPIDR affinity");
    }
}

fn wake_redistributor() {
    let waker = read32(GICR_BASE + GICR_WAKER);
    write32(GICR_BASE + GICR_WAKER, waker & !GICR_WAKER_PROCESSOR_SLEEP);
    barrier();
    for _ in 0..POLL_LIMIT {
        if read32(GICR_BASE + GICR_WAKER) & GICR_WAKER_CHILDREN_ASLEEP == 0 {
            return;
        }
        core::hint::spin_loop();
    }
    fail("the redistributor did not wake (ChildrenAsleep stayed set)");
}

fn init_cpu_interface() {
    let sre = read_icc_sre();
    write_icc_sre(sre | 1);
    isb();
    if read_icc_sre() & 1 == 0 {
        fail("ICC_SRE_EL1.SRE did not set: no system-register CPU interface");
    }

    // EOImode = 0: EOIR drops priority and deactivates in one write.
    write_icc_ctlr(0);
    isb();
    if read_icc_ctlr() & (1 << 1) != 0 {
        fail("ICC_CTLR_EL1.EOImode is not 0");
    }

    let pmr = 0xffu64;
    write_icc_pmr(pmr);
    isb();
    if read_icc_pmr() <= u64::from(PPI_PRIORITY) {
        fail("ICC_PMR_EL1 masks the armed PPI priority");
    }
}

fn configure_ppi() {
    let bit = 1u32 << PPI_INTID;

    let group = read32(GICR_SGI_BASE + GICR_IGROUPR0);
    let group = if SCENARIO.group0 {
        group & !bit
    } else {
        group | bit
    };
    write32(GICR_SGI_BASE + GICR_IGROUPR0, group);
    if (read32(GICR_SGI_BASE + GICR_IGROUPR0) & bit != 0) == SCENARIO.group0 {
        fail("PPI 30 did not take its group");
    }

    // Level-sensitive: clear both configuration bits for this PPI.
    let shift = (PPI_INTID - 16) * 2;
    let config = read32(GICR_SGI_BASE + GICR_ICFGR1);
    write32(GICR_SGI_BASE + GICR_ICFGR1, config & !(0b11 << shift));
    if read32(GICR_SGI_BASE + GICR_ICFGR1) & (0b11 << shift) != 0 {
        fail("PPI 30 did not become level-sensitive");
    }

    set_priority(PPI_INTID, PPI_PRIORITY, "PPI 30");

    write32(GICR_SGI_BASE + GICR_ISENABLER0, bit);
    wait_gicr_rwp();
    if read32(GICR_SGI_BASE + GICR_ISENABLER0) & bit == 0 {
        fail("PPI 30 did not enable");
    }
}

fn configure_sgi(intid: u32) {
    if intid >= 16 {
        fail("the stray source is not an SGI");
    }
    let bit = 1u32 << intid;
    let group = read32(GICR_SGI_BASE + GICR_IGROUPR0) | bit;
    write32(GICR_SGI_BASE + GICR_IGROUPR0, group);
    if read32(GICR_SGI_BASE + GICR_IGROUPR0) & bit == 0 {
        fail("the stray SGI did not take Group 1");
    }
    set_priority(intid, SGI_PRIORITY, "the stray SGI");
    write32(GICR_SGI_BASE + GICR_ISENABLER0, bit);
    wait_gicr_rwp();
    if read32(GICR_SGI_BASE + GICR_ISENABLER0) & bit == 0 {
        fail("the stray SGI did not enable");
    }
}

fn set_priority(intid: u32, priority: u32, what: &str) {
    // Byte-wide priority field for this INTID, written as a 32-bit RMW.
    let offset = GICR_IPRIORITYR + (intid as usize & !3);
    let shift = (intid & 3) * 8;
    let word = read32(GICR_SGI_BASE + offset);
    write32(
        GICR_SGI_BASE + offset,
        (word & !(0xff << shift)) | (priority << shift),
    );
    let readback = (read32(GICR_SGI_BASE + offset) >> shift) & 0xff;
    if readback != priority {
        panic!("M2b vector gate: priority readback mismatch for {what}");
    }
}

fn enable_distributor_group() {
    let bit = if SCENARIO.group0 {
        GICD_CTLR_ENABLE_GRP0
    } else {
        GICD_CTLR_ENABLE_GRP1NS
    };
    let ctlr = read32(GICD_BASE + GICD_CTLR) | bit;
    write32(GICD_BASE + GICD_CTLR, ctlr);
    wait_gicd_rwp();
    if read32(GICD_BASE + GICD_CTLR) & bit == 0 {
        fail("the distributor group did not enable");
    }
}

fn enable_cpu_group() {
    write_igrpen(1);
    isb();
    if read_igrpen() & 1 == 0 {
        fail("the CPU interface group did not enable");
    }
}

fn wait_gicd_rwp() {
    for _ in 0..POLL_LIMIT {
        if read32(GICD_BASE + GICD_CTLR) & GICD_CTLR_RWP == 0 {
            return;
        }
        core::hint::spin_loop();
    }
    fail("GICD_CTLR.RWP did not clear");
}

fn wait_gicr_rwp() {
    for _ in 0..POLL_LIMIT {
        if read32(GICR_BASE + GICR_CTLR) & GICR_CTLR_RWP == 0 {
            return;
        }
        core::hint::spin_loop();
    }
    fail("GICR_CTLR.RWP did not clear");
}

// --- The gate ---------------------------------------------------------------

/// Terminal path for every vector, reached with the slot's kind in `x0`.
///
/// The captured registers come from `__m2bv_gate_capture`, which reads them in
/// one pinned assembly block: `SPSR_EL1` and `ELR_EL1` were frozen by the
/// exception entry, and the one IAR read acknowledges the pending INTID. This
/// function compares all four with the scenario's pinned values and prints
/// exactly one banner line. It never reads `ESR_EL1` at all: the architecture
/// leaves `ESR_EL1` UNKNOWN for IRQ and FIQ, so no syndrome is defined for them.
/// It never returns.
#[unsafe(no_mangle)]
extern "C" fn m2bf_unexpected(kind: u64) -> ! {
    let mut captured = [0u64; 3];
    let group0 = u64::from(SCENARIO.group0);
    // SAFETY: `captured` is a live three-word array on this stack; the callee
    // writes exactly those three words, reads only PSTATE/ELR and acknowledges
    // one interrupt.
    unsafe { __m2bv_gate_capture(group0, captured.as_mut_ptr()) };
    let spsr = captured[0];
    let elr = captured[1];
    let intid = captured[2];
    let site = addr_of!(__m2bv_site) as u64;
    let elr_expected = site.wrapping_add(SCENARIO.elr_bias);

    if kind == SCENARIO.kind_expected
        && spsr == SCENARIO.spsr_expected
        && elr == elr_expected
        && intid == SCENARIO.intid_expected
    {
        panic!(
            "M2b vector gate: ok kind={} spsr={:#x} elr={:#x} intid={}",
            kind, spsr, elr, intid
        );
    }
    panic!(
        "M2b vector gate: FAIL kind={} want={} spsr={:#x} want={:#x} elr={:#x} \
         want={:#x} intid={} want={}",
        kind,
        SCENARIO.kind_expected,
        spsr,
        SCENARIO.spsr_expected,
        elr,
        elr_expected,
        intid,
        SCENARIO.intid_expected
    );
}

/// Named by `__m2bf_enable_mmu` in `vectors.s`, which this image links but never
/// calls: this image has no regime and never turns the MMU on.
#[unsafe(no_mangle)]
extern "C" fn m2bf_mmu_already_on() -> ! {
    fail("this image never enables the MMU")
}

/// One formatted fail-stop reason. Every call site is before the row's unmask,
/// so a deviation from the pinned controller state never reaches the gate.
fn fail(message: &str) -> ! {
    panic!("M2b vector gate: {}", message)
}

// --- System-register access -------------------------------------------------

macro_rules! read_sysreg {
    ($name:ident, $register:literal) => {
        fn $name() -> u64 {
            let value: u64;
            // SAFETY: the register is readable at EL1 and has no side effect.
            unsafe {
                asm!(concat!("mrs {}, ", $register), out(reg) value,
                     options(nomem, nostack, preserves_flags));
            }
            value
        }
    };
}

read_sysreg!(read_sctlr, "sctlr_el1");
read_sysreg!(read_vbar, "vbar_el1");
read_sysreg!(read_daif, "daif");
read_sysreg!(read_icc_sre, "S3_0_C12_C12_5");
read_sysreg!(read_icc_ctlr, "S3_0_C12_C12_4");
read_sysreg!(read_icc_pmr, "S3_0_C4_C6_0");

fn read_igrpen() -> u64 {
    let value: u64;
    // SAFETY: the group enable register selected by the scenario is readable at
    // EL1 in the single-security-state profile.
    unsafe {
        if SCENARIO.group0 {
            asm!("mrs {}, S3_0_C12_C12_6", out(reg) value,
                 options(nomem, nostack, preserves_flags));
        } else {
            asm!("mrs {}, S3_0_C12_C12_7", out(reg) value,
                 options(nomem, nostack, preserves_flags));
        }
    }
    value
}

fn write_igrpen(value: u64) {
    // SAFETY: the group enable register selected by the scenario is writable at
    // EL1 and controls only this group's signalling to this core.
    unsafe {
        if SCENARIO.group0 {
            asm!("msr S3_0_C12_C12_6, {v}", v = in(reg) value,
                 options(nomem, nostack, preserves_flags));
        } else {
            asm!("msr S3_0_C12_C12_7, {v}", v = in(reg) value,
                 options(nomem, nostack, preserves_flags));
        }
    }
}

fn write_vbar(value: u64) {
    // SAFETY: the address is the checked 2 KiB aligned vector block; installing
    // it needs no translation and no other state.
    unsafe {
        asm!("msr vbar_el1, {vbar}", vbar = in(reg) value,
             options(nomem, nostack, preserves_flags));
    }
}

fn write_icc_sre(value: u64) {
    // SAFETY: `ICC_SRE_EL1.SRE` selects the system-register CPU interface; the
    // profile rejects a controller that does not implement it.
    unsafe {
        asm!("msr S3_0_C12_C12_5, {v}", v = in(reg) value,
             options(nomem, nostack, preserves_flags));
    }
}

fn write_icc_ctlr(value: u64) {
    // SAFETY: `ICC_CTLR_EL1` is writable at EL1; EOImode = 0 is the fixed
    // single-write EOI policy of this probe.
    unsafe {
        asm!("msr S3_0_C12_C12_4, {v}", v = in(reg) value,
             options(nomem, nostack, preserves_flags));
    }
}

fn write_icc_pmr(value: u64) {
    // SAFETY: `ICC_PMR_EL1` is writable at EL1; the probe sets one fixed mask
    // value and verifies the readback.
    unsafe {
        asm!("msr S3_0_C4_C6_0, {v}", v = in(reg) value,
             options(nomem, nostack, preserves_flags));
    }
}

// --- Fixed-address device access --------------------------------------------

fn read32(address: usize) -> u32 {
    // SAFETY: every caller passes an address in the fixed QEMU virt GICv3 frames
    // named at the top of the GIC section, 4-byte aligned, accessed as device
    // memory with the MMU off. No Rust reference is created.
    unsafe { core::ptr::read_volatile(address as *const u32) }
}

fn write32(address: usize, value: u32) {
    // SAFETY: same frame and alignment argument as `read32`; the writes are the
    // documented GICv3 configuration registers of this one controller.
    unsafe { core::ptr::write_volatile(address as *mut u32, value) }
}

fn read64(address: usize) -> u64 {
    // SAFETY: `GICR_TYPER` is a 64-bit register in the fixed redistributor frame,
    // 8-byte aligned, with the MMU off. No Rust reference is created.
    unsafe { core::ptr::read_volatile(address as *const u64) }
}

fn barrier() {
    // SAFETY: `dsb sy`/`isb` are barriers with no memory operand and cannot fault
    // at EL1. They order GIC MMIO and system-register effects.
    unsafe {
        asm!("dsb sy", options(nostack, preserves_flags));
        asm!("isb", options(nostack, preserves_flags));
    }
}

fn isb() {
    // SAFETY: `isb` is a context-synchronization barrier with no memory operand.
    unsafe {
        asm!("isb", options(nomem, nostack, preserves_flags));
    }
}

fn yes(value: bool) -> &'static str {
    if value { "yes" } else { "no" }
}

/// Panic banner instead of unwinding: the image links no unwinder and aborts
/// panics. The banner goes out through the reviewed M1 emergency path, the one
/// documented ambient console access, because a panic handler cannot receive the
/// `Uart` capability.
#[panic_handler]
fn panic(info: &PanicInfo<'_>) -> ! {
    emergency::report(PANIC_BANNER, info)
}
