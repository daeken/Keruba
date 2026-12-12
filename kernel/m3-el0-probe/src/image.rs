//! The M3 EL0 execution probe: fixed EL1 tables, one EL0 entry, one trap.
//!
//! # What this module does, in order
//!
//! 1. Checks the boot contract it was handed (EL1h, affinity 0, one core,
//!    DAIF masked) and the CPU's support for the 4 KiB translation granule.
//! 2. Builds five fixed page tables in BSS: an identity map of the image and
//!    the rest of RAM, one Device block for the PL011 console, and one 2 MiB
//!    user region whose three pages are the EL0 code page, the EL0 read-only
//!    page and the EL0 stack page. Every store is read back before the MMU is
//!    enabled. RAM below the image (the first 2 MiB block outside the mapped
//!    image pages) and the space after the image in that block stay unmapped,
//!    so this is not an identity map of all of RAM.
//! 3. Installs the vector table, verifies all sixteen slot offsets, and reads
//!    VBAR_EL1 back.
//! 4. Enables the translation regime in the reviewed assembly (ordered
//!    `DSB SY; TLBI VMALLE1; DSB SY; ISB` before and after the writes), then
//!    reads MAIR/TCR/TTBR0/TTBR1/SCTLR back and requires the exact values.
//! 5. Reads the EL0 program through its user mapping (evidence that the map is
//!    live and points at the linked bytes), enters EL0 at the compiled entry
//!    with SP_EL0 = 0x2000_3000 and SPSR_EL1 = 0x3c0, and returns only after
//!    the trap handler has authenticated the one expected event. Two builds
//!    never return, and their fail-stop is the observed result: `reject`
//!    enters a program that issues `svc #1`, and `wrong-site` enters the same
//!    positive program with the `nop` at 0x1c replaced by `svc #0`, so the
//!    trap carries the positive syndrome but an off-site return address.
//! 6. Prints the exact observation, powers the machine off with PSCI.
//!
//! # Failure containment
//!
//! Every unexpected exception kind, any trap that does not match the compiled
//! expectation exactly, a duplicate or nested trap, and any readback mismatch
//! go through the panic banner and PSCI off. The handler never writes
//! ELR_EL1/SPSR_EL1; only the assembly route installs the resume address. All
//! handler records use load/check/store with a release publication, never an
//! atomic read-modify-write, so the handler cannot lower to an exclusive-monitor
//! retry loop.
//!
//! # Trust
//!
//! Unproved, in `docs/m3-el0-probe.md`: the table contents are reviewed Rust
//! constants, the transition and MMU-enable assembly is reviewed line by line,
//! and the architecture behaviour (descriptor fields, TCR/MAIR/SCTLR effects,
//! exception entry, ERET, the preferred return addresses) is external
//! specification, not a proof. Nothing here claims a general EL0 or isolation
//! property.

#![allow(unsafe_code)]

use core::arch::{asm, global_asm};
use core::fmt::Write as _;
use core::panic::PanicInfo;
use core::ptr::{addr_of, addr_of_mut};
use core::sync::atomic::{AtomicU32, AtomicU64, Ordering};

use arch_aarch64::console::Uart;
use arch_aarch64::{cpu, emergency, psci};

global_asm!(include_str!("vectors.s"));
// `el0_wrong_site.s` is the same payload with the `nop` at 0x1c replaced by
// `svc #0`. It is assembled only for that build; every other word is identical
// and the runner pins both code pages against the same word list.
#[cfg(feature = "wrong-site-probe")]
global_asm!(include_str!("el0_wrong_site.s"));
#[cfg(not(feature = "wrong-site-probe"))]
global_asm!(include_str!("el0_user.s"));

// --- Symbols defined by the assembly and the linker script ------------------

unsafe extern "C" {
    static __m3_vectors: u8;
    static __m3_vector_sp0_sync: u8;
    static __m3_vector_sp0_irq: u8;
    static __m3_vector_sp0_fiq: u8;
    static __m3_vector_sp0_serror: u8;
    static __m3_vector_spx_sync: u8;
    static __m3_vector_spx_irq: u8;
    static __m3_vector_spx_fiq: u8;
    static __m3_vector_spx_serror: u8;
    static __m3_vector_lower_a64_sync: u8;
    static __m3_vector_lower_a64_irq: u8;
    static __m3_vector_lower_a64_fiq: u8;
    static __m3_vector_lower_a64_serror: u8;
    static __m3_vector_lower_a32_sync: u8;
    static __m3_vector_lower_a32_irq: u8;
    static __m3_vector_lower_a32_fiq: u8;
    static __m3_vector_lower_a32_serror: u8;
    static __m3_el0_code: u8;
    static __m3_el0_rodata: u8;
    static __m3_el0_svc_site: u8;
    static __m3_el0_store_site: u8;
    static __m3_el0_refused: u8;
    static __m3_el0_reject: u8;
    static __m3_el0_resume: u8;
    fn __m3_el0_enter(pc: u64, sp: u64, spsr: u64);
    fn __m3_enable_mmu(l1: u64, mair: u64, tcr: u64);
}

// --- Fixed addresses and contract values (link-time asserted) ---------------

const PANIC_BANNER: &str = "¡AY KERUBA!";

/// `SPSR_EL1` used to enter EL0: EL0t with D, A, I and F masked and NZCV zero.
const SPSR_EL0T_DAIF: u64 = 0x3c0;
/// The route's `SPSR_EL1` for the return to EL1: EL1h with DAIF masked.
/// The route installs this literal in `vectors.s`; the smoke lint checks the
/// disassembly for it, so it is deliberately pinned here as well.
#[allow(dead_code)]
const SPSR_EL1H_DAIF: u64 = 0x3c5;
const DAIF_ALL: u64 = 0x3c0;

const IMAGE_BASE: u64 = 0x0000_0000_4008_0000;
const VECTORS_ADDR: u64 = 0x0000_0000_4008_1000;
const TEXT_END: u64 = 0x0000_0000_4008_8000;
const USER_CODE_PA: u64 = 0x0000_0000_4008_8000;
const USER_RODATA_PA: u64 = 0x0000_0000_4008_9000;
const RW_PAGE_LO: u64 = 0x0000_0000_4008_c000;
const RW_PAGE_HI: u64 = 0x0000_0000_4009_4000;

const RAM_BASE: u64 = 0x0000_0000_4000_0000;
const RAM_BLOCKS: usize = 64;
const UART_BLOCK_INDEX: usize = 72;
const UART_PA: u64 = 0x0000_0000_0900_0000;

const USER_CODE_VA: u64 = 0x2000_0000;
const USER_RODATA_VA: u64 = 0x2000_1000;
const USER_STACK_VA: u64 = 0x2000_2000;
const USER_SP: u64 = 0x2000_3000;
const USER_L2_INDEX: usize = 256;

/// Offset of the `svc #0` word in the code page; its `ELR_EL1` is + 4.
const SVC_SITE_OFFSET: u64 = 0x20;
/// Offset of the faulting `str x2, [x1]` word in the code page (the abort
/// `ELR_EL1`).
const STORE_SITE_OFFSET: u64 = 0x58;
/// Offset of the refused-write entry point in the code page.
const REFUSED_ENTRY_OFFSET: u64 = 0x40;
/// Offset of the rejection entry point in the code page (`svc #1`).
const REJECT_ENTRY_OFFSET: u64 = 0x80;
/// Offset of the wrong-site `svc #0` of the `wrong-site-probe` payload, whose
/// `ELR_EL1` is the compiled site itself rather than site + 4.
#[cfg(feature = "wrong-site-probe")]
const OFF_SITE_OFFSET: u64 = 0x1c;

/// The little-endian word in the EL0 read-only page (`"KERU"`).
const USER_DATA_WORD: u32 = 0x4b45_5255;
/// Encoding of `svc #0`, checked through the user mapping before entry.
const SVC_WORD: u32 = 0xd400_0001;
/// Encoding of `str x2, [x1]`, checked through the user mapping before entry.
const STORE_WORD: u32 = 0xf900_0022;
/// Encoding of `svc #1`, the near-miss trap of the rejection build, checked
/// through the user mapping before entry in every build.
const REJECT_SVC_WORD: u32 = 0xd400_0021;

#[cfg(not(feature = "refused-write-probe"))]
const EC_SVC64: u64 = 0x15;
#[cfg(feature = "refused-write-probe")]
const EC_DATA_ABORT_LOWER: u64 = 0x24;
const ESR_IL: u64 = 1 << 25;
/// `WnR` is bit 6 of a data-abort ISS (bit 8 is `CM`, cache maintenance).
#[cfg(feature = "refused-write-probe")]
const ESR_WNR: u64 = 1 << 6;
#[cfg(feature = "refused-write-probe")]
const DFSC_MASK: u64 = 0x3f;
/// Permission fault, level 3 (the user read-only page).
#[cfg(feature = "refused-write-probe")]
const DFSC_L3_PERMISSION: u64 = 0x0f;

const MAIR_EL1_VALUE: u64 = 0x00ff;
const TCR_EL1_VALUE: u64 = 0xb590_3519;

/// `ID_AA64MMFR0_EL1.TGran4[31:28]`: `0b0000` means the 4 KiB granule is
/// supported and `0b1111` means it is not, so support is tested by requiring
/// the field to be zero, not by looking for a set bit.
const ID_AA64MMFR0_TGRAN4_SHIFT: u32 = 28;
const ID_AA64MMFR0_TGRAN4_MASK: u64 = 0xf << ID_AA64MMFR0_TGRAN4_SHIFT;
const SCTLR_M: u64 = 1 << 0;
const SCTLR_C: u64 = 1 << 2;
const SCTLR_I: u64 = 1 << 12;
const SCTLR_WXN: u64 = 1 << 19;
/// `A` (1), `SA` (3), `SA0` (4), `EE` (25) and `UCI` (26). Bit 24 is `E0E`,
/// the EL0 data endianness: writable, not cleared here, deliberately unasserted.
const SCTLR_MUST_BE_CLEAR: u64 = (1 << 1) | (1 << 3) | (1 << 4) | (1 << 25) | (1 << 26);
const SCTLR_MUST_BE_SET: u64 = SCTLR_M | SCTLR_C | SCTLR_I | SCTLR_WXN;

// --- Translation-table descriptor encoding ---------------------------------

const ATTR_NORMAL: u64 = 0; // MAIR attr0: Normal WB non-transient RA/WA
const ATTR_DEVICE: u64 = 1 << 2; // MAIR attr1: Device-nGnRnE
const SH_INNER: u64 = 0b11 << 8;
const AF: u64 = 1 << 10;
const AP_EL1_RW: u64 = 0b00 << 6;
const AP_EL0_RW: u64 = 0b01 << 6;
const AP_EL1_RO: u64 = 0b10 << 6;
const AP_EL0_RO: u64 = 0b11 << 6;
const NG: u64 = 1 << 11;
const PXN: u64 = 1 << 53;
const UXN: u64 = 1 << 54;

const DESC_BLOCK: u64 = 0b01;
const DESC_TABLE: u64 = 0b11;
const DESC_PAGE: u64 = 0b11;

const RAM_BLOCK: u64 = DESC_BLOCK | ATTR_NORMAL | SH_INNER | AF | AP_EL1_RW | PXN | UXN;
const DEVICE_BLOCK: u64 = DESC_BLOCK | ATTR_DEVICE | AF | AP_EL1_RW | PXN | UXN;
/// EL1 read-only executable: PXN clear, UXN set, AP read-only at EL1.
const PAGE_KERNEL_TEXT: u64 = DESC_PAGE | ATTR_NORMAL | SH_INNER | AF | AP_EL1_RO | UXN;
const PAGE_KERNEL_RO: u64 = DESC_PAGE | ATTR_NORMAL | SH_INNER | AF | AP_EL1_RO | PXN | UXN;
const PAGE_KERNEL_RW: u64 = DESC_PAGE | ATTR_NORMAL | SH_INNER | AF | AP_EL1_RW | PXN | UXN;
/// EL0 read-only and executable (UXN clear, PXN set, AP read-only at EL0).
const PAGE_USER_CODE: u64 = DESC_PAGE | ATTR_NORMAL | SH_INNER | AF | AP_EL0_RO | NG | PXN;
const PAGE_USER_RO: u64 = DESC_PAGE | ATTR_NORMAL | SH_INNER | AF | AP_EL0_RO | NG | PXN | UXN;
const PAGE_USER_RW: u64 = DESC_PAGE | ATTR_NORMAL | SH_INNER | AF | AP_EL0_RW | NG | PXN | UXN;

// Pin the exact encodings the contract documents; a field edit that changes
// one of them must be a deliberate contract change, not a silent shift.
const _: () = assert!(RAM_BLOCK == 0x0060_0000_0000_0701);
const _: () = assert!(DEVICE_BLOCK == 0x0060_0000_0000_0405);
const _: () = assert!(PAGE_KERNEL_TEXT == 0x0040_0000_0000_0783);
const _: () = assert!(PAGE_KERNEL_RO == 0x0060_0000_0000_0783);
const _: () = assert!(PAGE_KERNEL_RW == 0x0060_0000_0000_0703);
const _: () = assert!(PAGE_USER_CODE == 0x0020_0000_0000_0fc3);
const _: () = assert!(PAGE_USER_RO == 0x0060_0000_0000_0fc3);
const _: () = assert!(PAGE_USER_RW == 0x0060_0000_0000_0f43);
// Write permission implies execute-never for every EL0-reachable page except
// the code page, and the code page is read-only: no writable mapping can be
// executed at EL0.
const _: () = assert!(PAGE_USER_CODE & (AP_EL0_RO) == AP_EL0_RO);
const _: () = assert!(PAGE_USER_CODE & UXN == 0);
const _: () = assert!(PAGE_USER_RO & UXN != 0 && PAGE_USER_RW & UXN != 0);

// --- Fixed page tables in BSS ----------------------------------------------

const TABLE_ENTRIES: usize = 512;

/// One 4 KiB translation table. `repr(C, align(4096))` makes the alignment (and
/// therefore the physical address handed to TTBR0_EL1) a type property.
#[repr(C, align(4096))]
struct Table([u64; TABLE_ENTRIES]);

/// One 4 KiB page, used for the EL0 stack.
#[repr(C, align(4096))]
struct Page([u8; 4096]);

static mut L1: Table = Table([0; TABLE_ENTRIES]);
static mut L2_LOW: Table = Table([0; TABLE_ENTRIES]);
static mut L2_RAM: Table = Table([0; TABLE_ENTRIES]);
static mut L3_USER: Table = Table([0; TABLE_ENTRIES]);
static mut L3_IMAGE: Table = Table([0; TABLE_ENTRIES]);
static mut USER_STACK: Page = Page([0; 4096]);

// --- Handler records -------------------------------------------------------

static HANDLER_ACTIVE: AtomicU32 = AtomicU32::new(0);
static TRAP_COUNT: AtomicU32 = AtomicU32::new(0);
static TRAP_ESR: AtomicU64 = AtomicU64::new(0);
static TRAP_ELR: AtomicU64 = AtomicU64::new(0);
static TRAP_SPSR: AtomicU64 = AtomicU64::new(0);
static TRAP_SP_EL0: AtomicU64 = AtomicU64::new(0);
static TRAP_FAR: AtomicU64 = AtomicU64::new(0);
static TRAP_X0: AtomicU64 = AtomicU64::new(0);
static TRAP_X1: AtomicU64 = AtomicU64::new(0);

// --- Build markers ---------------------------------------------------------

// The builds are one image and one EL0 program; only the feature decides which
// pinned program is entered and which event is admitted. The four builds the
// smoke selects are the one-feature configurations: `image`, plus
// `refused-write-probe`, `reject-probe` or `wrong-site-probe`. Several probe
// features may be enabled at once (`--all-features`); the precedence below is
// refused-write, reject, wrong-site, positive, and the payload is the
// wrong-site page whenever that feature is on. A build that combines
// `wrong-site-probe` with another mode feature therefore has that mode's marker
// and expectation over the wrong-site code page; the runner's code-word check
// rejects it, and no script boots one. The `wrong-site` payload supplies the
// code page whose extra word is never reached by the other programs.
#[cfg(feature = "refused-write-probe")]
const MODE_MARKER: &str = "M3 EL0 refused-write probe";
#[cfg(all(feature = "reject-probe", not(feature = "refused-write-probe")))]
const MODE_MARKER: &str = "M3 EL0 reject probe";
#[cfg(all(
    feature = "wrong-site-probe",
    not(any(feature = "refused-write-probe", feature = "reject-probe"))
))]
const MODE_MARKER: &str = "M3 EL0 wrong-site probe";
#[cfg(not(any(
    feature = "refused-write-probe",
    feature = "reject-probe",
    feature = "wrong-site-probe"
)))]
const MODE_MARKER: &str = "M3 EL0 positive probe";

// --- Composition entry point -----------------------------------------------

/// Composition entry point, called once from the reviewed M1 boot trampoline
/// (`arch_aarch64::boot::keruba_arch_entry`).
///
/// `#[unsafe(no_mangle)]` fixes the symbol the boot assembly reaches; the ABI is
/// contractually `extern "C" fn(Uart) -> !`, entered at EL1h with DAIF masked,
/// one core running, `.bss` zeroed, `SP_EL1` selected and a valid stack.
#[unsafe(no_mangle)]
pub extern "C" fn keruba_kernel_main(mut uart: Uart) -> ! {
    // Retain the mode marker in .rodata so the runner can prove which build it
    // booted; it is never printed.
    core::hint::black_box(MODE_MARKER.as_bytes());

    check_boot_contract();
    let _ = writeln!(
        uart,
        "M3 EL0: boot ok, el={} daif_masked={} aff0={}",
        cpu::current_el(),
        yes(read_daif() & DAIF_ALL == DAIF_ALL),
        cpu::mpidr_aff0(),
    );
    uart.sync();

    let setup = prepare();
    if !setup.ok() {
        panic!("M3 EL0: translation regime readback failed: {setup:?}");
    }
    let _ = writeln!(
        uart,
        "M3 EL0: tables active, mair_ok={} tcr_ok={} ttbr0_ok={} ttbr1_zero={} \
         mmu_on={} wxn_set={}",
        yes(setup.mair_ok),
        yes(setup.tcr_ok),
        yes(setup.ttbr0_ok),
        yes(setup.ttbr1_zero),
        yes(setup.mmu_on),
        yes(setup.wxn_set),
    );
    let _ = writeln!(
        uart,
        "M3 EL0: user pages mapped, code={:#x} code_word={:#x} rodata={:#x} \
         stack={:#x} sp={:#x}",
        USER_CODE_VA, setup.user_data_word, USER_RODATA_VA, USER_STACK_VA, USER_SP,
    );
    uart.sync();

    let observation = enter_el0(&mut uart);
    let expected = expected();
    if !observation.matches(&expected) {
        panic!(
            "M3 EL0: trap did not match the pinned event: esr={:#x} elr={:#x} \
             spsr={:#x} sp_el0={:#x} far={:#x} x0={:#x} x1={:#x}",
            observation.esr,
            observation.elr,
            observation.spsr,
            observation.sp_el0,
            observation.far,
            observation.x0,
            observation.x1,
        );
    }
    report_event(&mut uart, &observation, &expected);

    let _ = writeln!(uart, "M3 EL0: probe complete, outcome={}", OUTCOME);
    uart.sync();
    psci::system_off()
}

// The rejection and wrong-site builds never reach a success line: the handler
// refuses the trap and the route fails closed, so their `OUTCOME` is unreachable
// by construction and exists only to keep the shared code well typed.
#[cfg(feature = "refused-write-probe")]
const OUTCOME: &str = "refused-write";
#[cfg(all(feature = "reject-probe", not(feature = "refused-write-probe")))]
const OUTCOME: &str = "rejected";
#[cfg(all(
    feature = "wrong-site-probe",
    not(any(feature = "refused-write-probe", feature = "reject-probe"))
))]
const OUTCOME: &str = "rejected";
#[cfg(not(any(
    feature = "refused-write-probe",
    feature = "reject-probe",
    feature = "wrong-site-probe"
)))]
const OUTCOME: &str = "svc";

// --- Boot contract ---------------------------------------------------------

fn check_boot_contract() {
    if cpu::current_el() != 1 {
        panic!("M3 EL0: the image must enter at EL1");
    }
    if cpu::sp_sel() != 1 {
        panic!("M3 EL0: SP_EL1 must be selected (EL1h)");
    }
    if cpu::mpidr_aff0() != 0 {
        panic!("M3 EL0: only affinity 0 may run (QEMU -smp 1)");
    }
    if read_daif() & DAIF_ALL != DAIF_ALL {
        panic!("M3 EL0: the translation regime must be installed with DAIF masked");
    }
}

// --- Fixed translation regime ----------------------------------------------

#[derive(Debug, Clone, Copy)]
struct Setup {
    mair_ok: bool,
    tcr_ok: bool,
    ttbr0_ok: bool,
    ttbr1_zero: bool,
    mmu_on: bool,
    wxn_set: bool,
    user_data_word: u32,
}

impl Setup {
    fn ok(&self) -> bool {
        self.mair_ok
            && self.tcr_ok
            && self.ttbr0_ok
            && self.ttbr1_zero
            && self.mmu_on
            && self.wxn_set
            && self.user_data_word == USER_DATA_WORD
    }
}

/// Build the tables, install the vectors, enable the regime and read it all back.
fn prepare() -> Setup {
    let tgran4 = (read_id_aa64mmfr0() & ID_AA64MMFR0_TGRAN4_MASK) >> ID_AA64MMFR0_TGRAN4_SHIFT;
    if tgran4 != 0 {
        panic!(
            "M3 EL0: the CPU does not support the 4 KiB translation granule: \
             ID_AA64MMFR0_EL1.TGran4={tgran4:#x}"
        );
    }
    if read_sctlr() & SCTLR_M != 0 {
        panic!("M3 EL0: the MMU must be off before the fixed regime is installed");
    }

    let l1 = build_tables();

    let vbar = addr_of!(__m3_vectors) as u64;
    if vbar != VECTORS_ADDR || vbar & 0x7ff != 0 {
        panic!("M3 EL0: vector table is at {vbar:#x}, not the 2 KiB aligned contract address");
    }
    check_vector_layout(vbar);
    write_vbar(vbar);
    isb();
    if read_vbar() != vbar {
        panic!("M3 EL0: VBAR_EL1 readback does not match the installed vectors");
    }

    // SAFETY: the L1 table is page aligned, the tables describe an identity map
    // of the text we are executing and of the stack we are using, the vector
    // table is installed, and the fixed values are the contract's.
    unsafe { __m3_enable_mmu(l1, MAIR_EL1_VALUE, TCR_EL1_VALUE) };

    let user_data_word = read_user_u32(USER_RODATA_VA);
    let svc_word = read_user_u32(USER_CODE_VA + SVC_SITE_OFFSET);
    let store_word = read_user_u32(USER_CODE_VA + STORE_SITE_OFFSET);
    let reject_word = read_user_u32(USER_CODE_VA + REJECT_ENTRY_OFFSET);
    if svc_word != SVC_WORD || store_word != STORE_WORD || reject_word != REJECT_SVC_WORD {
        panic!(
            "M3 EL0: the user code page does not hold the compiled program: \
             svc={svc_word:#x} store={store_word:#x} reject={reject_word:#x}"
        );
    }

    // The wrong-site payload must actually contain the extra `svc #0`, or the
    // build would silently run the positive program and its banner would be
    // indistinguishable from a resumed trap.
    #[cfg(feature = "wrong-site-probe")]
    {
        let off_site_word = read_user_u32(USER_CODE_VA + OFF_SITE_OFFSET);
        if off_site_word != SVC_WORD {
            panic!(
                "M3 EL0: the wrong-site payload does not hold `svc #0` at {OFF_SITE_OFFSET:#x}: \
                 {off_site_word:#x}"
            );
        }
    }

    let sctlr = read_sctlr();
    Setup {
        mair_ok: read_mair() == MAIR_EL1_VALUE,
        tcr_ok: read_tcr() == TCR_EL1_VALUE,
        ttbr0_ok: read_ttbr0() == l1,
        ttbr1_zero: read_ttbr1() == 0,
        mmu_on: sctlr & SCTLR_M != 0,
        wxn_set: sctlr & SCTLR_MUST_BE_SET == SCTLR_MUST_BE_SET && sctlr & SCTLR_MUST_BE_CLEAR == 0,
        user_data_word,
    }
}

struct Tables {
    l1: u64,
    code: u64,
    rodata: u64,
    stack: u64,
}

fn build_tables() -> u64 {
    let tables = Tables {
        l1: table_base(addr_of_mut!(L1)),
        code: addr_of!(__m3_el0_code) as u64,
        rodata: addr_of!(__m3_el0_rodata) as u64,
        stack: page_base(addr_of_mut!(USER_STACK).cast::<u8>()),
    };
    let l2_low = table_base(addr_of_mut!(L2_LOW));
    let l2_ram = table_base(addr_of_mut!(L2_RAM));
    let l3_user = table_base(addr_of_mut!(L3_USER));
    let l3_image = table_base(addr_of_mut!(L3_IMAGE));

    let bases = [tables.l1, l2_low, l2_ram, l3_user, l3_image];
    let mut index = 0;
    while index < bases.len() {
        let mut other = index + 1;
        while other < bases.len() {
            if bases[index] == bases[other] {
                panic!("M3 EL0: two page tables share a page");
            }
            other += 1;
        }
        index += 1;
    }

    if tables.code != USER_CODE_PA || tables.rodata != USER_RODATA_PA {
        panic!(
            "M3 EL0: EL0 pages are at {:#x}/{:#x}, not the linked contract addresses",
            tables.code, tables.rodata
        );
    }
    if tables.rodata != tables.code + 0x1000 {
        panic!("M3 EL0: EL0 code and read-only pages are not adjacent");
    }
    if tables.stack < RW_PAGE_LO || tables.stack + 0x1000 > RW_PAGE_HI {
        panic!("M3 EL0: the EL0 stack page is outside the identity-mapped RW region");
    }
    if addr_of!(__m3_el0_svc_site) as u64 != tables.code + SVC_SITE_OFFSET
        || addr_of!(__m3_el0_store_site) as u64 != tables.code + STORE_SITE_OFFSET
        || addr_of!(__m3_el0_refused) as u64 != tables.code + REFUSED_ENTRY_OFFSET
        || addr_of!(__m3_el0_reject) as u64 != tables.code + REJECT_ENTRY_OFFSET
    {
        panic!("M3 EL0: the EL0 site labels do not match the pinned offsets");
    }
    let resume = addr_of!(__m3_el0_resume) as u64;
    if resume < IMAGE_BASE || resume >= TEXT_END || resume & 3 != 0 {
        panic!("M3 EL0: the resume label is outside the image text");
    }

    for base in bases {
        clear_table(base);
    }

    // Level 1: entry 0 covers 0..1 GiB (UART block + the user region), entry 1
    // covers 1..2 GiB (RAM). Every other 512 GiB slice is invalid.
    set_entry(tables.l1, 0, l2_low | DESC_TABLE);
    set_entry(tables.l1, 1, l2_ram | DESC_TABLE);

    // Level 2 low: one Device block for the PL011, one table for the user region.
    set_entry(l2_low, UART_BLOCK_INDEX, UART_PA | DEVICE_BLOCK);
    set_entry(l2_low, USER_L2_INDEX, l3_user | DESC_TABLE);

    // Level 2 RAM: block 0 holds the image and gets a level 3 table; blocks
    // 1..63 are plain Normal RW/NX RAM.
    set_entry(l2_ram, 0, l3_image | DESC_TABLE);
    let mut block = 1;
    while block < RAM_BLOCKS {
        set_entry(
            l2_ram,
            block,
            (RAM_BASE + ((block as u64) << 21)) | RAM_BLOCK,
        );
        block += 1;
    }

    // Level 3 user: code, read-only data, stack, at their pinned VAs.
    set_entry(l3_user, 0, tables.code | PAGE_USER_CODE);
    set_entry(l3_user, 1, tables.rodata | PAGE_USER_RO);
    set_entry(l3_user, 2, tables.stack | PAGE_USER_RW);

    // Level 3 image (VA 0x4000_0000..0x4020_0000): page 0x4008_0000 = index 128.
    let mut page = 0;
    while page < 8 {
        set_entry(
            l3_image,
            128 + page,
            (IMAGE_BASE + ((page as u64) << 12)) | PAGE_KERNEL_TEXT,
        );
        page += 1;
    }
    page = 0;
    while page < 4 {
        set_entry(
            l3_image,
            136 + page,
            (USER_CODE_PA + ((page as u64) << 12)) | PAGE_KERNEL_RO,
        );
        page += 1;
    }
    page = 0;
    while page < 8 {
        set_entry(
            l3_image,
            140 + page,
            (RW_PAGE_LO + ((page as u64) << 12)) | PAGE_KERNEL_RW,
        );
        page += 1;
    }
    page = 0;
    while page < 16 {
        set_entry(
            l3_image,
            148 + page,
            (RW_PAGE_HI + ((page as u64) << 12)) | PAGE_KERNEL_RW,
        );
        page += 1;
    }

    tables.l1
}

fn table_base(table: *mut Table) -> u64 {
    page_base(table.cast::<u8>())
}

fn page_base(page: *mut u8) -> u64 {
    let base = page as u64;
    if base & 0xfff != 0 {
        panic!("M3 EL0: a fixed page is not 4 KiB aligned");
    }
    if base >= 1 << 32 {
        panic!("M3 EL0: a fixed page is outside the 32-bit physical address size");
    }
    base
}

fn clear_table(table: u64) {
    let entries = table as *mut u64;
    let mut index = 0;
    while index < TABLE_ENTRIES {
        // SAFETY: `table` is one fixed 4 KiB page and `index` is in bounds.
        unsafe { entries.add(index).write_volatile(0) };
        index += 1;
    }
    index = 0;
    while index < TABLE_ENTRIES {
        if unsafe { entries.add(index).read_volatile() } != 0 {
            panic!("M3 EL0: a page-table entry did not read back as zero");
        }
        index += 1;
    }
}

fn set_entry(table: u64, index: usize, value: u64) {
    let entries = table as *mut u64;
    // SAFETY: `table` is one fixed 4 KiB page and `index` is in bounds.
    unsafe { entries.add(index).write_volatile(value) };
    if unsafe { entries.add(index).read_volatile() } != value {
        panic!("M3 EL0: page-table entry {index} did not read back");
    }
}

fn check_vector_layout(base: u64) {
    let slots: [(u64, u64); 16] = [
        (0x000, addr_of!(__m3_vector_sp0_sync) as u64),
        (0x080, addr_of!(__m3_vector_sp0_irq) as u64),
        (0x100, addr_of!(__m3_vector_sp0_fiq) as u64),
        (0x180, addr_of!(__m3_vector_sp0_serror) as u64),
        (0x200, addr_of!(__m3_vector_spx_sync) as u64),
        (0x280, addr_of!(__m3_vector_spx_irq) as u64),
        (0x300, addr_of!(__m3_vector_spx_fiq) as u64),
        (0x380, addr_of!(__m3_vector_spx_serror) as u64),
        (0x400, addr_of!(__m3_vector_lower_a64_sync) as u64),
        (0x480, addr_of!(__m3_vector_lower_a64_irq) as u64),
        (0x500, addr_of!(__m3_vector_lower_a64_fiq) as u64),
        (0x580, addr_of!(__m3_vector_lower_a64_serror) as u64),
        (0x600, addr_of!(__m3_vector_lower_a32_sync) as u64),
        (0x680, addr_of!(__m3_vector_lower_a32_irq) as u64),
        (0x700, addr_of!(__m3_vector_lower_a32_fiq) as u64),
        (0x780, addr_of!(__m3_vector_lower_a32_serror) as u64),
    ];
    for (offset, address) in slots {
        if address.wrapping_sub(base) != offset {
            panic!("M3 EL0: vector slot {offset:#05x} is at {address:#x} (base {base:#x})");
        }
    }
}

// --- EL0 entry and observation ---------------------------------------------

#[derive(Debug, Clone, Copy)]
struct Observation {
    count: u32,
    esr: u64,
    elr: u64,
    spsr: u64,
    sp_el0: u64,
    far: u64,
    x0: u64,
    x1: u64,
}

struct Expected {
    esr_mask: u64,
    esr_value: u64,
    elr: u64,
    far_mask: u64,
    far_value: u64,
    x0: u64,
    x1: u64,
}

impl Observation {
    fn matches(&self, expected: &Expected) -> bool {
        self.count == 1
            && self.esr & expected.esr_mask == expected.esr_value
            && self.elr == expected.elr
            && self.spsr == SPSR_EL0T_DAIF
            && self.sp_el0 == USER_SP
            && self.far & expected.far_mask == expected.far_value
            && self.x0 == expected.x0
            && self.x1 == expected.x1
    }
}

#[cfg(not(feature = "refused-write-probe"))]
fn expected() -> Expected {
    Expected {
        // SVC from AArch64, 32-bit instruction, immediate 0: nothing else set.
        esr_mask: !0,
        esr_value: (EC_SVC64 << 26) | ESR_IL,
        // SVC reports the following instruction as its preferred return.
        elr: USER_CODE_VA + SVC_SITE_OFFSET + 4,
        far_mask: 0,
        far_value: 0,
        x0: u64::from(USER_DATA_WORD),
        x1: USER_RODATA_VA,
    }
}

#[cfg(feature = "refused-write-probe")]
fn expected() -> Expected {
    Expected {
        // Data abort from a lower EL: EC/IL/WnR/DFSC are checked; the
        // syndrome-validity fields are not part of the contract.
        esr_mask: (DFSC_MASK << 26) | ESR_IL | ESR_WNR | DFSC_MASK,
        esr_value: (EC_DATA_ABORT_LOWER << 26) | ESR_IL | ESR_WNR | DFSC_L3_PERMISSION,
        // An abort reports the faulting instruction itself.
        elr: USER_CODE_VA + STORE_SITE_OFFSET,
        far_mask: !0,
        far_value: USER_RODATA_VA,
        // x0 is still the entry PC; x1 is the store address.
        x0: USER_CODE_VA + REFUSED_ENTRY_OFFSET,
        x1: USER_RODATA_VA,
    }
}

fn entry_offset() -> u64 {
    if cfg!(feature = "refused-write-probe") {
        REFUSED_ENTRY_OFFSET
    } else if cfg!(feature = "reject-probe") {
        REJECT_ENTRY_OFFSET
    } else {
        0
    }
}

fn enter_el0(uart: &mut Uart) -> Observation {
    let entry_pc = USER_CODE_VA + entry_offset();
    let _ = writeln!(
        uart,
        "M3 EL0: entering el0, pc={:#x} sp={:#x} spsr={:#x}",
        entry_pc, USER_SP, SPSR_EL0T_DAIF,
    );
    uart.sync();

    // SAFETY: the vectors are installed, the EL0 pages and stack are mapped
    // with the compiled permissions, and the fixed entry/SPSR pair is the
    // contract's. The call returns only after the trap route has authenticated
    // the compiled event and resumed at EL1h; every other exception stops the
    // image through the panic banner.
    unsafe { __m3_el0_enter(entry_pc, USER_SP, SPSR_EL0T_DAIF) };

    let el = cpu::current_el();
    let sp_sel = cpu::sp_sel();
    let sp_el0 = read_sp_el0();
    let daif = read_daif();
    if el != 1 || sp_sel != 1 || sp_el0 != USER_SP || daif & DAIF_ALL != DAIF_ALL {
        panic!(
            "M3 EL0: did not resume at EL1h with the pinned state: el={el} \
             sp_sel={sp_sel} sp_el0={sp_el0:#x} daif={daif:#x}"
        );
    }
    let observation = read_observation();
    let _ = writeln!(
        uart,
        "M3 EL0: returned to el1 current_el={} sp_el0={:#x}",
        el, sp_el0,
    );
    uart.sync();
    observation
}

fn read_observation() -> Observation {
    let count = TRAP_COUNT.load(Ordering::Acquire);
    if count != 1 {
        panic!("M3 EL0: expected exactly one trap record, saw {count}");
    }
    Observation {
        count,
        esr: TRAP_ESR.load(Ordering::Relaxed),
        elr: TRAP_ELR.load(Ordering::Relaxed),
        spsr: TRAP_SPSR.load(Ordering::Relaxed),
        sp_el0: TRAP_SP_EL0.load(Ordering::Relaxed),
        far: TRAP_FAR.load(Ordering::Relaxed),
        x0: TRAP_X0.load(Ordering::Relaxed),
        x1: TRAP_X1.load(Ordering::Relaxed),
    }
}

#[cfg(not(feature = "refused-write-probe"))]
fn report_event(uart: &mut Uart, observation: &Observation, expected: &Expected) {
    let esr = observation.esr;
    let _ = writeln!(
        uart,
        "M3 EL0: svc trapped ec={:#x} imm={} elr={:#x} elr_matches={} spsr={:#x} \
         sp_el0={:#x} x0={:#x}",
        (esr >> 26) & 0x3f,
        esr & 0xffff,
        observation.elr,
        yes(observation.elr == expected.elr),
        observation.spsr,
        observation.sp_el0,
        observation.x0,
    );
    uart.sync();

    let el1_read = read_user_u32(USER_RODATA_VA);
    if el1_read != USER_DATA_WORD || u64::from(el1_read) != observation.x0 {
        panic!(
            "M3 EL0: the EL1 read of the user read-only page disagrees: \
             el1={el1_read:#x} el0={:#x}",
            observation.x0
        );
    }
    let _ = writeln!(
        uart,
        "M3 EL0: el0 observed {:#x} matches={} el1_read={:#x}",
        observation.x0,
        yes(u64::from(el1_read) == observation.x0),
        el1_read,
    );
    uart.sync();
}

#[cfg(feature = "refused-write-probe")]
fn report_event(uart: &mut Uart, observation: &Observation, expected: &Expected) {
    // The EL0 control store wrote this word to the program's own stack page
    // before the faulting store. Reading it back at EL1 is what makes the run
    // discriminate "EL0 can write" from "every EL0 store faults".
    let stack_word = read_user_u32(USER_STACK_VA);
    if stack_word != USER_DATA_WORD {
        panic!(
            "M3 EL0: the EL0 control store to the stack page did not land: \
             {stack_word:#x}"
        );
    }
    let esr = observation.esr;
    let _ = writeln!(
        uart,
        "M3 EL0: el0 write refused ec={:#x} dfsc={:#x} wnr={} far={:#x} \
         far_matches={} elr={:#x} elr_matches={} spsr={:#x} sp_el0={:#x} x0={:#x} \
         stack_word={:#x}",
        (esr >> 26) & 0x3f,
        esr & DFSC_MASK,
        yes(esr & ESR_WNR != 0),
        observation.far,
        yes(observation.far == expected.far_value),
        observation.elr,
        yes(observation.elr == expected.elr),
        observation.spsr,
        observation.sp_el0,
        observation.x0,
        stack_word,
    );
    uart.sync();
}

// --- Trap handler and fail-stop ----------------------------------------------

/// The lower-EL AArch64 synchronous route's Rust half.
///
/// `frame` points at two saved EL0 registers: x0 at `[0]`, x1 at `[8]`. The
/// function returns 1 only when the captured event is exactly the compiled
/// one; 0 makes the route fail-stop instead of resuming.
#[unsafe(no_mangle)]
extern "C" fn m3_el0_trap(frame: *const u64) -> u64 {
    // Load/check/store, not `swap`: an atomic read-modify-write can lower to an
    // exclusive-monitor retry loop, and the handler must have bounded work.
    if HANDLER_ACTIVE.load(Ordering::Acquire) != 0 {
        panic!("M3 EL0: nested exception in the trap route");
    }
    HANDLER_ACTIVE.store(1, Ordering::Release);

    if read_daif() & DAIF_ALL != DAIF_ALL {
        panic!("M3 EL0: trap entered with DAIF unmasked");
    }

    let esr = read_esr();
    let elr = read_elr();
    let spsr = read_spsr();
    let sp_el0 = read_sp_el0();
    let far = read_far();
    // SAFETY: the route passes a 16-byte frame holding the saved x0/x1.
    let x0 = unsafe { frame.read() };
    let x1 = unsafe { frame.add(1).read() };

    let expected = expected();
    if esr & expected.esr_mask != expected.esr_value
        || elr != expected.elr
        || spsr != SPSR_EL0T_DAIF
        || sp_el0 != USER_SP
        || far & expected.far_mask != expected.far_value
        || x0 != expected.x0
        || x1 != expected.x1
    {
        return 0;
    }

    if TRAP_COUNT.load(Ordering::Relaxed) != 0 {
        panic!("M3 EL0: trap record already published");
    }
    TRAP_ESR.store(esr, Ordering::Relaxed);
    TRAP_ELR.store(elr, Ordering::Relaxed);
    TRAP_SPSR.store(spsr, Ordering::Relaxed);
    TRAP_SP_EL0.store(sp_el0, Ordering::Relaxed);
    TRAP_FAR.store(far, Ordering::Relaxed);
    TRAP_X0.store(x0, Ordering::Relaxed);
    TRAP_X1.store(x1, Ordering::Relaxed);
    TRAP_COUNT.store(1, Ordering::Release);
    1
}

/// Terminal path for every vector that is not the one compiled event.
#[unsafe(no_mangle)]
extern "C" fn m3_el0_unexpected(kind: u64) -> ! {
    panic!(
        "M3 EL0: unexpected exception kind={} esr={:#x} elr={:#x} spsr={:#x}",
        kind,
        read_esr(),
        read_elr(),
        read_spsr(),
    )
}

/// Terminal path when the MMU is already on before the fixed regime is installed.
#[unsafe(no_mangle)]
extern "C" fn m3_mmu_already_on() -> ! {
    panic!("M3 EL0: the MMU was already enabled");
}

// --- System-register access ------------------------------------------------

fn read_id_aa64mmfr0() -> u64 {
    let value: u64;
    // SAFETY: ID_AA64MMFR0_EL1 is readable at EL1 and has no side effect.
    unsafe {
        asm!("mrs {}, id_aa64mmfr0_el1", out(reg) value,
             options(nomem, nostack, preserves_flags));
    }
    value
}

fn read_sctlr() -> u64 {
    let value: u64;
    // SAFETY: SCTLR_EL1 is readable at EL1 and has no side effect.
    unsafe {
        asm!("mrs {}, sctlr_el1", out(reg) value,
             options(nomem, nostack, preserves_flags));
    }
    value
}

fn read_mair() -> u64 {
    let value: u64;
    // SAFETY: MAIR_EL1 is readable at EL1 and has no side effect.
    unsafe {
        asm!("mrs {}, mair_el1", out(reg) value,
             options(nomem, nostack, preserves_flags));
    }
    value
}

fn read_tcr() -> u64 {
    let value: u64;
    // SAFETY: TCR_EL1 is readable at EL1 and has no side effect.
    unsafe {
        asm!("mrs {}, tcr_el1", out(reg) value,
             options(nomem, nostack, preserves_flags));
    }
    value
}

fn read_ttbr0() -> u64 {
    let value: u64;
    // SAFETY: TTBR0_EL1 is readable at EL1 and has no side effect.
    unsafe {
        asm!("mrs {}, ttbr0_el1", out(reg) value,
             options(nomem, nostack, preserves_flags));
    }
    value
}

fn read_ttbr1() -> u64 {
    let value: u64;
    // SAFETY: TTBR1_EL1 is readable at EL1 and has no side effect.
    unsafe {
        asm!("mrs {}, ttbr1_el1", out(reg) value,
             options(nomem, nostack, preserves_flags));
    }
    value
}

fn read_vbar() -> u64 {
    let value: u64;
    // SAFETY: VBAR_EL1 is readable at EL1 and has no side effect.
    unsafe {
        asm!("mrs {}, vbar_el1", out(reg) value,
             options(nomem, nostack, preserves_flags));
    }
    value
}

fn write_vbar(value: u64) {
    // SAFETY: the address is the checked 2 KiB aligned vector block; installing
    // it before the regime is enabled is the contract.
    unsafe {
        asm!("msr vbar_el1, {vbar}", vbar = in(reg) value,
             options(nomem, nostack, preserves_flags));
    }
}

fn read_esr() -> u64 {
    let value: u64;
    // SAFETY: ESR_EL1 describes the current exception and has no side effect.
    unsafe {
        asm!("mrs {}, esr_el1", out(reg) value,
             options(nomem, nostack, preserves_flags));
    }
    value
}

fn read_elr() -> u64 {
    let value: u64;
    // SAFETY: ELR_EL1 is readable at EL1 and has no side effect.
    unsafe {
        asm!("mrs {}, elr_el1", out(reg) value,
             options(nomem, nostack, preserves_flags));
    }
    value
}

fn read_spsr() -> u64 {
    let value: u64;
    // SAFETY: SPSR_EL1 reports the interrupted state and has no side effect.
    unsafe {
        asm!("mrs {}, spsr_el1", out(reg) value,
             options(nomem, nostack, preserves_flags));
    }
    value
}

fn read_far() -> u64 {
    let value: u64;
    // SAFETY: FAR_EL1 reports the faulting address and has no side effect.
    unsafe {
        asm!("mrs {}, far_el1", out(reg) value,
             options(nomem, nostack, preserves_flags));
    }
    value
}

fn read_sp_el0() -> u64 {
    let value: u64;
    // SAFETY: SP_EL0 is readable at EL1 and has no side effect.
    unsafe {
        asm!("mrs {}, sp_el0", out(reg) value,
             options(nomem, nostack, preserves_flags));
    }
    value
}

fn read_daif() -> u64 {
    let value: u64;
    // SAFETY: DAIF is readable at EL1 and has no side effect.
    unsafe {
        asm!("mrs {}, daif", out(reg) value,
             options(nomem, nostack, preserves_flags));
    }
    value
}

fn isb() {
    // SAFETY: `isb` is a context-synchronization barrier with no memory operand.
    unsafe {
        asm!("isb", options(nomem, nostack, preserves_flags));
    }
}

fn read_user_u32(va: u64) -> u32 {
    // SAFETY: `va` is one of the fixed 4-byte aligned virtual addresses whose
    // translation the tables above install; the read has no side effect on the
    // read-only pages it is used for.
    unsafe { core::ptr::read_volatile(va as *const u32) }
}

fn yes(value: bool) -> &'static str {
    if value { "yes" } else { "no" }
}

/// Panic banner instead of unwinding: the image links no unwinder and aborts
/// panics. The banner goes out through the reviewed M1 emergency path, the one
/// documented ambient console access, because a panic handler cannot receive
/// the `Uart` capability.
#[panic_handler]
fn panic(info: &PanicInfo<'_>) -> ! {
    emergency::report(PANIC_BANNER, info)
}
